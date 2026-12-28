//! What every run of an AI fix shares about its round (Node's `RemediationRoundRun` and the
//! explanation of `Types/AutoRemediation/RemediationRound`): whose run it is, and the tool it
//! says why a round ends without a fix with.
//!
//! The tool changes nothing and only records what it is told: its arguments travel with the
//! run's own activity row, which the round's read parses ([`parse_round_explanation`]) -
//! nothing else stores them.

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::ask_ai::page_context::{collapse_white_space, utf16_prefix};
use crate::investigation_engine::{RunTool, RunToolOutcome};
use crate::llm::LLMToolDefinition;

/// The tool a round says why it ends without a fix with (`EXPLAIN_NO_FIX_TOOL_NAME`).
pub const EXPLAIN_NO_FIX_TOOL_NAME: &str = "explain_no_fix";
/// How much of the reason a reader is shown (`MAX_EXPLANATION_REASON_LENGTH`).
pub const MAX_EXPLANATION_REASON_LENGTH: usize = 600;
/// The most fixes ruled out it keeps (`MAX_RULED_OUT_FIXES`).
pub const MAX_RULED_OUT_FIXES: usize = 5;
/// How much of what a ruled-out fix would do is kept (`MAX_RULED_OUT_FIX_LENGTH`).
pub const MAX_RULED_OUT_FIX_LENGTH: usize = 300;
/// How much of why it was ruled out is kept (`MAX_RULED_OUT_WHY_NOT_LENGTH`).
pub const MAX_RULED_OUT_WHY_NOT_LENGTH: usize = 500;
/// The most commands of a ruled-out fix it keeps (`MAX_RULED_OUT_FIX_COMMANDS`).
pub const MAX_RULED_OUT_FIX_COMMANDS: usize = 5;
/// How much of one of them is kept (`MAX_ROUND_COMMAND_LENGTH`).
pub const MAX_ROUND_COMMAND_LENGTH: usize = 300;

/// What a citation of the tool's answer is called (`AI_TOOLKIT_CITATIONS.noFixReason`).
const NO_FIX_REASON_CITATION: &str = "Why there is no fix";

/// What a round's persona says about ending without a fix (`EXPLAIN_NO_FIX_RULE`).
pub const EXPLAIN_NO_FIX_RULE: &str = "- When you end without proposing or making any change - you could not tell the cause, no fix is safe, or the fix that would work is not allowed here - call explain_no_fix once, right before your final answer. Say why in one or two sentences a responder understands without the rest of your answer, and list each fix you considered and ruled out: what it would do, the commands it would run, and why you did not propose it (not safe, not allowed here, refused when you tried it, or would not fix the cause). A responder reads it on the incident to see what you weighed, so name real objects and never put a secret in it.";

/// The runbook pick's version of it: the fixes it weighs are the candidate runbooks
/// (`EXPLAIN_NO_RUNBOOK_RULE`).
pub const EXPLAIN_NO_RUNBOOK_RULE: &str = "- When you pick none, call explain_no_fix once, right before your final answer: say in one or two sentences why no runbook applies, and list each candidate runbook you ruled out (its name as the fix) with why it does not fit. A responder reads it on the incident, so it must make sense without the rest of your answer.";

/// Whether the run `run_id` is not the round's own (`isAnotherRunsRound`): a round tried again
/// names its new run before the run exists, so an older run of it - or a second press's - finds
/// another run named and never acts on the round. A round whose run is not linked yet is still
/// the run's own.
pub fn is_another_runs_round(round_run_id: Option<Uuid>, run_id: Uuid) -> bool {
    round_run_id.is_some_and(|round_run| round_run != run_id)
}

/// A fix the AI considered and did not propose or make (`RemediationRuledOutFix`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuledOutFix {
    /// What it would have done, in a few words.
    pub fix: String,
    /// The commands it would have run.
    pub commands: Vec<String>,
    /// Why it was not proposed.
    pub why_not: String,
}

/// Why a round ended without a fix, in the AI's words (`RemediationRoundExplanation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundExplanation {
    /// Why.
    pub reason: String,
    /// What it ruled out.
    pub ruled_out_fixes: Vec<RuledOutFix>,
}

/// One line of the AI's text: white space folded, cut at `max_length` (UTF-16 code units) with
/// "…" (`clipRoundText`). Anything but text is empty.
pub fn clip_round_text(value: Option<&Value>, max_length: usize) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let folded = collapse_white_space(text);
    if folded.encode_utf16().count() <= max_length {
        return folded;
    }
    let cut = utf16_prefix(&folded, max_length.saturating_sub(1));
    format!("{}…", cut.trim_end_matches(crate::llm::is_js_white_space))
}

/// A fix ruled out, as the AI wrote it: none without what it would do and why not
/// (`readRuledOutFix`).
fn read_ruled_out_fix(value: &Value) -> Option<RuledOutFix> {
    let entry = value.as_object()?;
    let fix = clip_round_text(entry.get("fix"), MAX_RULED_OUT_FIX_LENGTH);
    let why_not = clip_round_text(entry.get("whyNot"), MAX_RULED_OUT_WHY_NOT_LENGTH);
    if fix.is_empty() || why_not.is_empty() {
        return None;
    }
    let mut commands: Vec<String> = Vec::new();
    for command in entry
        .get("commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let text = clip_round_text(Some(command), MAX_ROUND_COMMAND_LENGTH);
        if !text.is_empty() && !commands.contains(&text) {
            commands.push(text);
        }
        if commands.len() >= MAX_RULED_OUT_FIX_COMMANDS {
            break;
        }
    }
    Some(RuledOutFix {
        fix,
        commands,
        why_not,
    })
}

/// The explanation as the AI wrote it - the tool's arguments: plain text only, each part
/// clipped, at most [`MAX_RULED_OUT_FIXES`] fixes. `None` when it says nothing
/// (`parseRemediationRoundExplanation`).
pub fn parse_round_explanation(value: &Value) -> Option<RoundExplanation> {
    let written = value.as_object()?;
    let reason = clip_round_text(written.get("reason"), MAX_EXPLANATION_REASON_LENGTH);
    let mut ruled_out_fixes = Vec::new();
    for fix in written
        .get("ruledOutFixes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(fix) = read_ruled_out_fix(fix) {
            ruled_out_fixes.push(fix);
        }
        if ruled_out_fixes.len() >= MAX_RULED_OUT_FIXES {
            break;
        }
    }
    if reason.is_empty() && ruled_out_fixes.is_empty() {
        return None;
    }
    Some(RoundExplanation {
        reason,
        ruled_out_fixes,
    })
}

/// The tool a round says why it ends without a fix with (`buildExplainNoFixTool`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ExplainNoFixTool;

#[async_trait]
impl RunTool for ExplainNoFixTool {
    fn definition(&self) -> LLMToolDefinition {
        LLMToolDefinition {
            name: EXPLAIN_NO_FIX_TOOL_NAME.to_string(),
            description: format!("Explain to the responders why this round ends without a fix. Call it once, right before your final answer, only when you propose or make no change. It changes nothing. At most {MAX_RULED_OUT_FIXES} ruled-out fixes; the reason is cut at {MAX_EXPLANATION_REASON_LENGTH} characters."),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "description": "Why there is no fix, in one or two plain sentences: what you found and what stops a fix (e.g. 'The pods are OOM-killed because their 512Mi limit is below their steady usage; raising the limit changes the Deployment, which only a person may approve on this cluster.').",
                    },
                    "ruledOutFixes": {
                        "type": "array",
                        "description": "Each fix you considered and did not propose or make. Leave it empty when you considered none.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "fix": {
                                    "type": "string",
                                    "description": "What the fix would do, in a few words (e.g. 'Raise the memory limit of deployment web to 1Gi').",
                                },
                                "commands": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": format!("The commands it would run, at most {MAX_RULED_OUT_FIX_COMMANDS}, exactly as you would write them."),
                                },
                                "whyNot": {
                                    "type": "string",
                                    "description": "Why you did not propose it: not safe, not allowed here, refused when you tried it, or it would not fix the cause.",
                                },
                            },
                            "required": ["fix", "whyNot"],
                        },
                    },
                },
                "required": ["reason"],
            }),
        }
    }

    async fn execute(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        let explanation = parse_round_explanation(&Value::Object(arguments.clone()))
            .filter(|explanation| !explanation.reason.is_empty());
        let Some(explanation) = explanation else {
            return RunToolOutcome {
                success: false,
                text: format!("{EXPLAIN_NO_FIX_TOOL_NAME} needs a reason: say in one or two sentences why this round ends without a fix, then call it again."),
                error_message: Some("The explanation had no reason.".to_string()),
                row_count: 0,
                citation_label: None,
            };
        };
        let fixes = explanation.ruled_out_fixes.len();
        let ruled_out = match fixes {
            0 => String::new(),
            1 => " and the 1 fix you ruled out".to_string(),
            count => format!(" and the {count} fixes you ruled out"),
        };
        RunToolOutcome {
            success: true,
            text: format!("Recorded. The responders will read why there is no fix{ruled_out}. Now write your final answer."),
            error_message: None,
            row_count: fixes,
            citation_label: Some(NO_FIX_REASON_CITATION.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_is_another_runs_only_when_it_names_another_run() {
        let run = Uuid::new_v4();
        assert!(!is_another_runs_round(None, run));
        assert!(!is_another_runs_round(Some(run), run));
        assert!(is_another_runs_round(Some(Uuid::new_v4()), run));
    }

    #[test]
    fn text_is_folded_and_clipped_with_an_ellipsis() {
        let value = json!("  one \n\t two   three ");
        assert_eq!(clip_round_text(Some(&value), 100), "one two three");
        assert_eq!(clip_round_text(Some(&value), 9), "one two…");
        assert_eq!(clip_round_text(Some(&json!(7)), 10), "");
        assert_eq!(clip_round_text(None, 10), "");
    }

    #[test]
    fn an_explanation_keeps_only_what_explains_something() {
        let parsed = parse_round_explanation(&json!({
            "reason": "  Pods are OOM-killed. ",
            "ruledOutFixes": [
                {"fix": "Raise the limit", "whyNot": "Needs approval", "commands": ["kubectl set resources", "kubectl set resources", 3]},
                {"fix": "Only a fix"},
                {"whyNot": "Only a reason"},
                "not an object",
            ],
        }));
        assert_eq!(
            parsed,
            Some(RoundExplanation {
                reason: "Pods are OOM-killed.".to_string(),
                ruled_out_fixes: vec![RuledOutFix {
                    fix: "Raise the limit".to_string(),
                    commands: vec!["kubectl set resources".to_string()],
                    why_not: "Needs approval".to_string(),
                }],
            })
        );
        assert_eq!(parse_round_explanation(&json!({"reason": "  "})), None);
        assert_eq!(parse_round_explanation(&json!("reason")), None);
        let many: Vec<Value> = (0..8)
            .map(|index| json!({"fix": format!("fix {index}"), "whyNot": "no"}))
            .collect();
        let parsed = parse_round_explanation(&json!({ "ruledOutFixes": many }));
        assert_eq!(
            parsed.map(|explanation| explanation.ruled_out_fixes.len()),
            Some(MAX_RULED_OUT_FIXES)
        );
    }

    #[tokio::test]
    async fn the_tool_records_a_reason_and_refuses_none() {
        let tool = ExplainNoFixTool;
        let arguments = json!({"reason": "Nothing fits.", "ruledOutFixes": [{"fix": "Restart", "whyNot": "No cause"}]})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let done = tool.execute(&arguments).await;
        assert!(done.success);
        assert_eq!(done.row_count, 1);
        assert_eq!(
            done.text,
            "Recorded. The responders will read why there is no fix and the 1 fix you ruled out. Now write your final answer."
        );
        assert_eq!(done.citation_label.as_deref(), Some("Why there is no fix"));
        let refused = tool.execute(&Map::new()).await;
        assert!(!refused.success);
        assert_eq!(
            refused.error_message.as_deref(),
            Some("The explanation had no reason.")
        );
    }
}

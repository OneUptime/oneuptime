//! What is hidden in a tool's answer before a model reads it (the `RedactionOptions` Node gave
//! each tool): one rule for Ask AI, a chat app, an investigation and the work on a fix.

use crate::redaction::{RedactionOptions, RedactionResult, ToolResultSerializer};
use crate::toolbox::ALL_AI_WRITE_TOOL_NAMES;

/// Reads of what OneUptime itself has written: its docs, and the workflow Builder's catalog.
/// They hold no secret, and an address in them, such as one of OneUptime's probes, is the answer.
const OWN_TEXTS: [&str; 4] = [
    "search_docs",
    "read_docs",
    "find_workflow_components",
    "check_workflow_draft",
];

/// Reads about security: who signed in from which address, and which file it was, is what was
/// asked for.
const SECURITY_READS: [&str; 6] = [
    "search_security_events",
    "security_event_summary",
    "query_security_cases",
    "lookup_threat_intel",
    "security_entity_activity",
    "query_security_playbooks",
];

/// What a model may read of `text`, the answer of the toolbox's tool `tool_name`: its secrets
/// hidden and, in all but the reads above and the actions, its addresses and people's data too.
/// An action says whom it invited, which address a new monitor checks and which commit it made:
/// somebody asked for that or approved it a moment ago, and the model tells them of it.
pub(crate) fn redact_tool_answer(tool_name: &str, text: &str) -> RedactionResult {
    if OWN_TEXTS.contains(&tool_name) {
        return RedactionResult {
            text: text.to_owned(),
            redaction_count: 0,
        };
    }
    let options = RedactionOptions {
        keep_security_observables: SECURITY_READS.contains(&tool_name)
            || ALL_AI_WRITE_TOOL_NAMES.contains(&tool_name),
    };
    ToolResultSerializer::redact_and_omit_embedded_data(text, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolbox::ALL_AI_READ_TOOL_NAMES;

    const SIGN_IN: &str = "ana@acme.io from 203.0.113.7, password=hunter22";

    #[test]
    fn a_security_read_keeps_who_and_from_where_and_hides_the_secret() {
        for tool in SECURITY_READS {
            let shown = redact_tool_answer(tool, SIGN_IN);
            assert_eq!(
                (shown.text.as_str(), shown.redaction_count),
                ("ana@acme.io from 203.0.113.7, password=[redacted]", 1),
                "{tool}"
            );
        }
    }

    #[test]
    fn an_action_says_whom_and_what_it_was_about_and_hides_the_secret() {
        let commit = "commitSha: 4a1f0c9d2b7e8f6a5c3d1e0b9a8f7e6d5c4b3a29";
        for tool in ALL_AI_WRITE_TOOL_NAMES {
            assert_eq!(
                redact_tool_answer(tool, SIGN_IN).text,
                "ana@acme.io from 203.0.113.7, password=[redacted]",
                "{tool}"
            );
            assert_eq!(redact_tool_answer(tool, commit).text, commit, "{tool}");
        }
    }

    #[test]
    fn what_oneuptime_wrote_itself_is_read_as_it_is() {
        for tool in OWN_TEXTS {
            assert_eq!(redact_tool_answer(tool, SIGN_IN).text, SIGN_IN, "{tool}");
        }
    }

    #[test]
    fn every_other_read_hides_them_all() {
        for tool in [
            "query_incidents",
            "search_logs",
            "read_code_file",
            "find_dashboard_page",
        ] {
            let shown = redact_tool_answer(tool, SIGN_IN);
            assert_eq!(
                (shown.text.as_str(), shown.redaction_count),
                (
                    "[redacted-email] from [redacted-ip], password=[redacted]",
                    3
                ),
                "{tool}"
            );
        }
    }

    #[test]
    fn the_tools_named_here_are_tools_of_the_toolbox() {
        for tool in OWN_TEXTS.iter().chain(&SECURITY_READS) {
            assert!(ALL_AI_READ_TOOL_NAMES.contains(tool), "{tool}");
        }
    }
}

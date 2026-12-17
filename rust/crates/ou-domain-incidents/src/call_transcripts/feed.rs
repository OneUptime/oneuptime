//! What an incident's feed says of its calls' transcripts (Node's
//! `IncidentCallTranscriptSave.getFeedMarkdown`, `IncidentCallTranscriptRemoval
//! .getRemovedFeedMarkdown` and `Common/Utils/VideoCall/CallSummaryFeedMarkdown.ts`).

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{BLUE_500, GRAY_500};

use super::text::TranscriptInfo;
use super::{TranscriptToSave, PROVIDER_SOURCE};
use crate::live_ai::{CallSummaryAction, CallSummaryPoint, CallSummaryV1};

/// The colour of an entry about a transcript added.
pub const ADDED_COLOR: &str = BLUE_500;
/// The colour of an entry about a transcript removed.
pub const REMOVED_COLOR: &str = GRAY_500;
/// The colour of an entry about what OneUptime AI read (`Indigo500`).
pub const READING_COLOR: &str = "#6366f1";

/// `getVideoCallProviderDisplayName`.
pub fn provider_name(provider: &str) -> &str {
    match provider {
        "GoogleMeet" => "Google Meet",
        "MicrosoftTeams" => "Microsoft Teams",
        "SlackHuddle" => "Slack huddle",
        "CustomLink" => "Meeting link",
        other => other,
    }
}

/// `getVideoCallNoun`.
pub fn call_noun(provider: &str) -> &'static str {
    match provider {
        "Zoom" => "Zoom meeting",
        "GoogleMeet" => "Google Meet call",
        "MicrosoftTeams" => "Microsoft Teams meeting",
        "SlackHuddle" => "Slack huddle",
        _ => "video call",
    }
}

/// What a call is called: a link somebody added by its title, or its connection's name
/// (`getVideoCallLabel`).
pub fn call_label(provider: &str, title: Option<&str>, connection_name: Option<&str>) -> String {
    let own_name = [title, connection_name]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|name| !name.is_empty())
        .filter(|_| provider == "CustomLink");
    own_name.unwrap_or(call_noun(provider)).to_string()
}

fn words(literals: &[&str], values: &[&str]) -> String {
    let values: Vec<MarkdownArg<'_>> = values.iter().map(|v| MarkdownArg::Text(v)).collect();
    FeedMarkdown::template(literals, &values).into_string()
}

/// A transcript was added to a call of `provider`.
pub fn transcript_added(provider: &str, save: &TranscriptToSave<'_>) -> String {
    let details = save.prepared.info.describe();
    if save.source != PROVIDER_SOURCE {
        return words(
            &["📝 added a transcript of the **", "**: ", "."],
            &[call_noun(provider), &details],
        );
    }
    let name = provider_name(provider);
    if save.user_id.is_none() {
        return words(
            &[
                "📝 OneUptime added the call's transcript from **",
                "** once the call was over: ",
                ".",
            ],
            &[name, &details],
        );
    }
    words(
        &["📝 added the call's transcript from **", "**: ", "."],
        &[name, &details],
    )
}

/// Why a transcript was taken back (`TranscriptRemovalReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalReason {
    /// A person asked.
    Person,
    /// OneUptime was removed from the account it was read through.
    SignInRemoved,
    /// The call was deleted.
    CallDeleted,
}

/// What was taken back of the call `label`, and why; `removed_transcript` is whether its
/// transcript was among it, or only what was read in one it had before.
pub fn transcript_removed(
    label: &str,
    provider: &str,
    reason: RemovalReason,
    removed_transcript: bool,
) -> String {
    let name = provider_name(provider);
    match (reason, removed_transcript) {
        (RemovalReason::CallDeleted, _) => words(
            &[
                "🗑️ removed the **",
                "**, with its transcript and what OneUptime AI read in it.",
            ],
            &[label],
        ),
        (RemovalReason::SignInRemoved, true) => words(
            &[
                "🗑️ OneUptime deleted the transcript of the **",
                "**, and what OneUptime AI read in it, because OneUptime was removed from the ",
                " account it was read through.",
            ],
            &[label, name],
        ),
        (RemovalReason::SignInRemoved, false) => words(
            &[
                "🗑️ OneUptime deleted what OneUptime AI read in the transcript of the **",
                "** it read from ",
                ", because OneUptime was removed from the ",
                " account it was read through. The transcript added since stays.",
            ],
            &[label, name, name],
        ),
        (RemovalReason::Person, true) => words(
            &[
                "🗑️ removed the transcript of the **",
                "** and what OneUptime AI read in it.",
            ],
            &[label],
        ),
        (RemovalReason::Person, false) => words(
            &[
                "🗑️ removed what OneUptime AI read in the transcript of the **",
                "**.",
            ],
            &[label],
        ),
    }
}

/// What OneUptime AI read in a call's transcript (`CallSummaryFeedMarkdown.getFeedMarkdown`).
pub fn reading(label: &str, summary: &CallSummaryV1, info: Option<&TranscriptInfo>) -> String {
    let read = match info.map(TranscriptInfo::describe) {
        Some(details) => words(
            &[
                "✨ OneUptime AI read the transcript of the **",
                "** (",
                ").",
            ],
            &[label, &details],
        ),
        None => words(
            &["✨ OneUptime AI read the transcript of the **", "**."],
            &[label],
        ),
    };
    let findings = |is_confirmed: bool| -> Vec<MarkdownText> {
        let of_kind = summary
            .findings
            .iter()
            .filter(|finding| (finding.kind == "Confirmed") == is_confirmed);
        of_kind
            .map(|finding| FeedMarkdown::text_with_code(&finding.text))
            .collect()
    };
    let points = |points: &[CallSummaryPoint]| -> Vec<MarkdownText> {
        let texts = points.iter().map(|point| point.text.as_str());
        texts.map(FeedMarkdown::text_with_code).collect()
    };
    let sections = [
        ("Confirmed on the call", findings(true)),
        ("Hypotheses", findings(false)),
        ("What was tried", points(&summary.steps_tried)),
        ("Decisions", points(&summary.decisions)),
        (
            "Follow-ups",
            summary.actions.iter().map(follow_up).collect(),
        ),
        ("Open questions", points(&summary.open_questions)),
    ];
    let mut blocks = vec![read, root_cause(summary)];
    for (title, points) in sections {
        if points.is_empty() {
            continue;
        }
        let items: Vec<MarkdownArg<'_>> = points.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&items, None);
        blocks.push(format!("**{title}**\n{}", list.as_str()));
    }
    blocks.join("\n\n")
}

fn follow_up(action: &CallSummaryAction) -> MarkdownText {
    let text = FeedMarkdown::text_with_code(&action.text);
    match action.owner.as_deref().filter(|owner| !owner.is_empty()) {
        Some(owner) => FeedMarkdown::template(
            &["", " (", ")"],
            &[MarkdownArg::Markdown(&text), MarkdownArg::Text(owner)],
        ),
        None => text,
    }
}

fn root_cause(summary: &CallSummaryV1) -> String {
    let cause = &summary.root_cause;
    let suggested = cause
        .summary
        .as_deref()
        .filter(|text| cause.outcome == "Suggested" && !text.is_empty());
    let Some(text) = suggested else {
        return "**Root cause:** not enough was said on the call to suggest one.".to_string();
    };
    let basis = if cause.basis.as_deref() == Some("StatedOnCall") {
        "Stated on the call"
    } else {
        "Inferred from the discussion"
    };
    let text = FeedMarkdown::text_with_code(text);
    format!(
        "**Suggested root cause** (not confirmed): {}\n{basis}. Use it as the incident's root cause, or dismiss it, on the incident's page.",
        text.as_str()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_ai::{CallSummaryFinding, CallSummaryRootCause};

    fn summary() -> CallSummaryV1 {
        CallSummaryV1 {
            version: 1,
            run_id: "run".to_string(),
            generated_at: String::new(),
            root_cause: CallSummaryRootCause {
                outcome: "Suggested".to_string(),
                summary: Some("`max_connections` is *50*".to_string()),
                basis: Some("StatedOnCall".to_string()),
                citations: Vec::new(),
            },
            findings: vec![
                CallSummaryFinding {
                    kind: "Hypothesis".to_string(),
                    text: "The deploy did it".to_string(),
                    citations: Vec::new(),
                },
                CallSummaryFinding {
                    kind: "Confirmed".to_string(),
                    text: "The pool is full".to_string(),
                    citations: Vec::new(),
                },
            ],
            steps_tried: Vec::new(),
            decisions: Vec::new(),
            actions: vec![CallSummaryAction {
                text: "Raise the pool".to_string(),
                owner: Some("Sam Lee".to_string()),
                citations: Vec::new(),
            }],
            open_questions: Vec::new(),
            lines_read: 3,
            parts_read: 1,
        }
    }

    #[test]
    fn what_was_read_is_said_in_sections_with_nothing_for_an_empty_one() {
        let info = TranscriptInfo {
            line_count: 3,
            speaker_count: 2,
            ..TranscriptInfo::default()
        };
        assert_eq!(
            reading("Zoom meeting", &summary(), Some(&info)),
            "✨ OneUptime AI read the transcript of the **Zoom meeting** (2 speakers, 3 remarks).\n\n\
             **Suggested root cause** (not confirmed): `max_connections` is \\*50\\*\n\
             Stated on the call. Use it as the incident's root cause, or dismiss it, on the incident's page.\n\n\
             **Confirmed on the call**\n- The pool is full\n\n\
             **Hypotheses**\n- The deploy did it\n\n\
             **Follow-ups**\n- Raise the pool (Sam Lee)"
        );
        let mut nothing = summary();
        nothing.root_cause.outcome = "NotEnoughDiscussion".to_string();
        nothing.findings.clear();
        nothing.actions.clear();
        assert_eq!(
            reading("video call", &nothing, None),
            "✨ OneUptime AI read the transcript of the **video call**.\n\n\
             **Root cause:** not enough was said on the call to suggest one."
        );
    }

    #[test]
    fn a_call_is_called_what_people_call_it() {
        let label = |provider, title, name| call_label(provider, title, name);
        assert_eq!(label("Zoom", Some("Bridge"), None), "Zoom meeting");
        assert_eq!(
            label("CustomLink", Some(" Bridge "), Some("War room")),
            "Bridge"
        );
        assert_eq!(label("CustomLink", Some(" "), Some("War room")), "War room");
        assert_eq!(label("CustomLink", None, None), "video call");
    }
}

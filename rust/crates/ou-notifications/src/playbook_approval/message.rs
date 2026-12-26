//! A playbook step's approval, read once and then worded for each of its readers
//! (`WorkspaceSecurityPlaybookApproval.getMessage`): the message as a workspace takes it, what a
//! notification of it says, and the lines of its email.

use ou_db_pg::workspace_messaging::{PlaybookApprovalEmailEvidence, WorkspaceType};

use super::{
    decision_buttons, ApprovalCase, ApprovalEvidence, ApprovalLine, ApprovalSource,
    ApprovalTargetView, ApprovalWords, RunApproval, Standing, APPROVE, BUTTON_OPEN_CASE, OPEN_CASE,
};
use crate::workspace_bot_posts::{PostBlock, PostButton};

/// Everything the message says, read from the run as it is now (`SecurityPlaybookApprovalAsk`).
#[derive(Debug, Clone)]
pub(crate) struct ApprovalAsk {
    pub(crate) approval: RunApproval,
    pub(crate) case_number: String,
    pub(crate) case_title: String,
    /// The approval on the case in OneUptime.
    pub(crate) case_url: String,
    /// The connection the step acts through, by its name.
    pub(crate) connection_name: Option<String>,
    /// How the message names whoever decided; empty when nobody did, or nobody knows them.
    pub(crate) decided_by: String,
    pub(crate) targets: Vec<ApprovalTargetView>,
    pub(crate) source: ApprovalSource,
    pub(crate) evidence: Vec<ApprovalEvidence>,
    /// The action that undoes the step's.
    pub(crate) undo_action: Option<&'static str>,
}

/// `lines` as a list, each on its own line.
fn bullets(lines: &[ApprovalLine], line_break: &str) -> String {
    lines
        .iter()
        .map(|line| format!("• {}", line.markdown))
        .collect::<Vec<_>>()
        .join(line_break)
}

impl ApprovalAsk {
    /// Whether the step still waits: only then is anybody asked.
    pub(crate) fn is_waiting(&self) -> bool {
        self.approval.standing == Standing::Waiting
    }

    fn headline(&self, words: ApprovalWords) -> ApprovalLine {
        let case = ApprovalCase {
            number: &self.case_number,
            title: &self.case_title,
            url: &self.case_url,
        };
        words.headline(&self.approval.standing, &case, &self.decided_by)
    }

    /// The headline as the message opens with it, and how an approved step goes since.
    fn opening(&self, words: ApprovalWords) -> String {
        let headline = self.headline(words).markdown;
        let icon = match self.approval.standing {
            Standing::Waiting => "⏸️",
            Standing::Approved { .. } => "✅",
            Standing::Rejected { .. } => "❌",
            Standing::NoLongerWaiting { .. } => "⏹️",
        };
        match words.progress(&self.approval.standing) {
            Some(progress) => format!("{icon} **{headline}** {}", progress.markdown),
            None => format!("{icon} **{headline}**"),
        }
    }

    /// What a notification of the message says: its headline, and how an approved step goes.
    pub(crate) fn notification_text(&self, words: ApprovalWords) -> String {
        let headline = self.headline(words).text;
        match words.progress(&self.approval.standing) {
            Some(progress) => format!("{headline} {}", progress.text),
            None => headline,
        }
    }

    /// The message in `words`, for `workspace` or, for none, for any: where the approval stands,
    /// what the step does and to what, who asked, the evidence and the undo, then its buttons.
    /// While the step waits they decide it, signed with `signing_key`, and a note says what each
    /// does.
    pub(crate) fn blocks(
        &self,
        words: ApprovalWords,
        workspace: Option<WorkspaceType>,
        signing_key: Option<&str>,
    ) -> Vec<PostBlock> {
        // A Microsoft Teams card draws one line break as a space.
        let line_break = match workspace {
            Some(WorkspaceType::MicrosoftTeams) => "\n\n",
            _ => "\n",
        };
        let mut action = words
            .action(&self.approval.action, self.connection_name.as_deref())
            .markdown;
        if !self.targets.is_empty() {
            let targets: Vec<ApprovalLine> = self
                .targets
                .iter()
                .map(|target| words.target(target))
                .collect();
            action.push_str(line_break);
            action.push_str(&bullets(&targets, line_break));
        }
        let mut blocks = vec![
            PostBlock::Markdown(self.opening(words)),
            PostBlock::Markdown(action),
            PostBlock::Markdown(words.source(&self.source).markdown),
        ];
        let evidence = words.evidence(&self.evidence);
        if !evidence.is_empty() {
            blocks.push(PostBlock::Markdown(bullets(&evidence, line_break)));
        }
        blocks.push(PostBlock::Markdown(words.undo(self.undo_action).markdown));

        let proposed = self.approval.proposed().len();
        let decisions = match signing_key {
            Some(key) if self.is_waiting() => {
                decision_buttons(&self.approval.round, proposed, key, words)
            }
            _ => Vec::new(),
        };
        let note = (!decisions.is_empty()).then(|| words.note(proposed > 1));
        let mut buttons: Vec<PostButton> = decisions
            .into_iter()
            .map(|(title, action_id, value)| PostButton {
                title,
                action_id: action_id.to_owned(),
                value,
                url: None,
                is_primary: action_id == APPROVE,
            })
            .collect();
        buttons.push(PostButton {
            title: words.label(BUTTON_OPEN_CASE),
            action_id: OPEN_CASE.to_owned(),
            value: String::new(),
            url: Some(self.case_url.clone()),
            is_primary: false,
        });
        blocks.push(PostBlock::Buttons(buttons));
        blocks.extend(note.map(PostBlock::Context));
        blocks
    }

    /// The approval as the lines of its email, in English.
    pub(crate) fn email(&self) -> PlaybookApprovalEmailEvidence {
        let words = ApprovalWords::in_english().with_days();
        let lines_of = |is_protected: bool| -> Vec<String> {
            self.targets
                .iter()
                .filter(|target| (target.state == "Protected") == is_protected)
                .map(|target| words.target(target).text)
                .collect()
        };
        PlaybookApprovalEmailEvidence {
            action: words
                .action(&self.approval.action, self.connection_name.as_deref())
                .text,
            targets: lines_of(false),
            left_alone: lines_of(true),
            evidence: words
                .evidence(&self.evidence)
                .into_iter()
                .map(|line| line.text)
                .collect(),
            undo: words.undo(self.undo_action).text,
            approval_url: self.case_url.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use uuid::Uuid;

    use super::super::{ApprovalRound, Progress};
    use super::*;

    fn target(value: &str, state: &str) -> ApprovalTargetView {
        ApprovalTargetView {
            value: value.to_owned(),
            reason: "On the Case".to_owned(),
            state: state.to_owned(),
            detail: None,
            protected_by: None,
            undone_by_name: None,
            undone_at: None,
        }
    }

    fn ask(standing: Standing) -> ApprovalAsk {
        ApprovalAsk {
            approval: RunApproval {
                round: ApprovalRound {
                    project_id: Uuid::from_u128(1),
                    run_id: Uuid::from_u128(2),
                    security_case_id: Uuid::from_u128(3),
                    step_index: 0,
                    step_id: "block".to_owned(),
                    targets_digest: "abcdefghijklmnopqrstuv".to_owned(),
                },
                action: "Block Address".to_owned(),
                connection_id: None,
                targets: vec![serde_json::json!({ "value": "203.0.113.5", "state": "Proposed" })],
                standing,
                started_by: None,
                playbook_name: "Contain".to_owned(),
                trigger: "Case Opened".to_owned(),
                is_one_step_run: false,
                automatic_response_policy_id: None,
            },
            case_number: "SEC-12".to_owned(),
            case_title: "SQL injection".to_owned(),
            case_url: "https://security.example.com/case".to_owned(),
            connection_name: None,
            decided_by: "Ada".to_owned(),
            targets: vec![
                target("203.0.113.5", "Proposed"),
                target("10.0.0.1", "Protected"),
            ],
            source: ApprovalSource::Playbook {
                playbook_name: "Contain".to_owned(),
                trigger: "Case Opened".to_owned(),
            },
            evidence: vec![ApprovalEvidence::NotProtected],
            undo_action: Some("Lift Address Block"),
        }
    }

    fn markdown_of(blocks: &[PostBlock]) -> Vec<&str> {
        blocks
            .iter()
            .filter_map(|block| match block {
                PostBlock::Markdown(text) | PostBlock::Context(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn titles_of(blocks: &[PostBlock]) -> Vec<&str> {
        blocks
            .iter()
            .filter_map(|block| match block {
                PostBlock::Buttons(buttons) => Some(buttons),
                _ => None,
            })
            .flatten()
            .map(|button| button.title.as_str())
            .collect()
    }

    #[test]
    fn a_waiting_step_asks_its_reader_in_their_language() {
        let german = ApprovalWords::in_language(Some("de"));
        let ask = ask(Standing::Waiting);
        let slack = ask.blocks(german, Some(WorkspaceType::Slack), Some("signing-key"));
        assert_eq!(
            markdown_of(&slack),
            [
                "⏸️ **Genehmigung nötig für [SEC-12](https://security.example.com/case): SQL injection**",
                "**Adresse sperren**\n• `203.0.113.5`: eine der Adressen des Falls\n• `10.0.0.1`: auf Ihrer Liste geschützter Entitäten, daher wird nie darauf eingewirkt",
                "Angefragt von Playbook **Contain**, das beim Öffnen des Falls gestartet wurde.",
                "• Nichts, worauf der Schritt wirkt, steht auf Ihrer Liste geschützter Entitäten.",
                "Rückgängig zu machen: jedes einzeln, mit **Sperre der Adresse aufheben** im Fall.",
                "Genehmigen führt diesen Schritt jetzt aus, in Ihrem Namen. Ablehnen beendet die Ausführung.",
            ]
        );
        assert_eq!(titles_of(&slack), ["Genehmigen", "Ablehnen", "Fall öffnen"]);
        assert_eq!(
            ask.notification_text(german),
            "Genehmigung nötig für SEC-12: SQL injection"
        );
        // Microsoft Teams needs an empty line between two lines of a list.
        let teams = ask.blocks(
            german,
            Some(WorkspaceType::MicrosoftTeams),
            Some("signing-key"),
        );
        assert_eq!(
            markdown_of(&teams)[1],
            "**Adresse sperren**\n\n• `203.0.113.5`: eine der Adressen des Falls\n\n• `10.0.0.1`: auf Ihrer Liste geschützter Entitäten, daher wird nie darauf eingewirkt"
        );
        // Nothing signs the decision yet: the case is still opened from it.
        assert_eq!(titles_of(&ask.blocks(german, None, None)), ["Fall öffnen"]);
    }

    #[test]
    fn a_decided_step_says_who_decided_and_how_it_went_and_asks_nobody() {
        let ask = ask(Standing::Approved {
            decided_by: None,
            decided_at: Some(DateTime::UNIX_EPOCH),
            progress: Progress::Running,
        });
        let german = ApprovalWords::in_language(Some("de"));
        let blocks = ask.blocks(german, Some(WorkspaceType::Slack), Some("signing-key"));
        assert_eq!(
            markdown_of(&blocks)[0],
            "✅ **Von Ada um {{TIME(1970-01-01T00:00:00Z)}} genehmigt** Läuft jetzt."
        );
        assert_eq!(titles_of(&blocks), ["Fall öffnen"]);
        assert_eq!(
            ask.notification_text(german),
            "Von Ada um 00:00 UTC genehmigt Läuft jetzt."
        );
        assert_eq!(
            ask.notification_text(ApprovalWords::in_english()),
            "Approved by Ada at 00:00 UTC Running now."
        );
        assert!(!ask.is_waiting());
    }

    #[test]
    fn an_email_is_in_english_and_lists_what_is_left_alone_on_its_own() {
        let email = ask(Standing::Waiting).email();
        assert_eq!(email.action, "Block the address");
        assert_eq!(email.targets, ["203.0.113.5: one of the case's addresses"]);
        assert_eq!(
            email.left_alone,
            ["10.0.0.1: on your protected list, so it is never acted on"]
        );
        assert_eq!(
            email.evidence,
            ["Nothing it acts on is on your protected list."]
        );
        assert_eq!(
            email.undo,
            "Can be undone: each one, with Lift the block on the address on the case."
        );
        assert_eq!(email.approval_url, "https://security.example.com/case");
    }
}

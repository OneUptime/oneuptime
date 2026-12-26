//! What a button does, for whoever has to connect their account before it does it (Node's
//! `MicrosoftTeamsConnectPrompt.describe`).

use uuid::Uuid;

use crate::chat_pages::{SUBMIT_PAGE_ABOUT_INCIDENT, VIEW_PAGE_ABOUT_INCIDENT};
use crate::chat_record_forms::FormPress;
use crate::chat_record_moves::RecordMove;
use crate::connect_requests::{
    ConnectPress, WorkspaceConnectRequestAgainKind, WorkspacePendingAction,
    WorkspacePendingActionKind,
};
use crate::playbook_approval::{self as playbook, APPROVE, SUBMIT_APPROVE_SOME, VIEW_APPROVE_SOME};
use crate::public_note_approval::{
    read_public_note_approval_value, APPROVE_PUBLIC_NOTE, SUBMIT_REJECT_PUBLIC_NOTE,
    VIEW_REJECT_PUBLIC_NOTE,
};
use crate::remediation_approval::{
    BUTTON_DISMISS, BUTTON_REVIEW_AND_APPROVE, DISMISS_REMEDIATION, SUBMIT_APPROVE_REMEDIATION,
    VIEW_APPROVE_REMEDIATION,
};
use crate::workflow_approval::{
    UNIFIED_APPROVAL_APPROVE_ACTION_ID, UNIFIED_APPROVAL_DISMISS_ACTION_ID,
};

/// What the button `action_id` with `value` does, in a product called `product_name`. A move of a
/// record and the approval of a public note are finished for them once they are connected;
/// anything else they press again, knowing who they are.
pub(crate) fn pressed_button(
    action_id: &str,
    value: &str,
    signing_key: Option<&str>,
    product_name: &str,
) -> ConnectPress {
    let pending = |kind, event_type: &str, event_id: Uuid| WorkspacePendingAction {
        kind,
        event_type: event_type.to_owned(),
        event_id: event_id.to_string(),
        message: None,
        public_note_approval: None,
    };
    if let Some(mv) = RecordMove::of_action(action_id) {
        // An id OneUptime wrote on its own card; anything else is not finished.
        let id = Uuid::try_parse(value.trim()).ok();
        return ConnectPress {
            pending_action: id.map(|id| pending(mv.button(), mv.kind().table(), id)),
            ..ConnectPress::to(&mv.action())
        };
    }
    if action_id == APPROVE_PUBLIC_NOTE {
        let note = read_public_note_approval_value(value, signing_key.unwrap_or_default());
        return ConnectPress {
            pending_action: note.map(|note| WorkspacePendingAction {
                public_note_approval: Some(value.to_owned()),
                ..pending(
                    WorkspacePendingActionKind::ApprovePublicNote,
                    note.kind.record_kind().table(),
                    note.record_id,
                )
            }),
            ..ConnectPress::to("approve this public note")
        };
    }
    if let Some(press) = FormPress::of_action(action_id) {
        let (kind, title) = press.button();
        return ConnectPress::to(&press.action()).again(kind, title);
    }
    let (purpose, button) = match action_id {
        VIEW_PAGE_ABOUT_INCIDENT | SUBMIT_PAGE_ABOUT_INCIDENT => {
            let press = ConnectPress::to("page someone about this incident");
            return press.again(WorkspaceConnectRequestAgainKind::MenuItem, "Page Someone");
        }
        VIEW_REJECT_PUBLIC_NOTE | SUBMIT_REJECT_PUBLIC_NOTE => {
            ("reject this public note", playbook::BUTTON_REJECT)
        }
        APPROVE => ("approve this playbook step", playbook::BUTTON_APPROVE),
        VIEW_APPROVE_SOME | SUBMIT_APPROVE_SOME => {
            ("approve this playbook step", playbook::BUTTON_APPROVE_SOME)
        }
        playbook::REJECT => ("reject this playbook step", playbook::BUTTON_REJECT),
        VIEW_APPROVE_REMEDIATION | SUBMIT_APPROVE_REMEDIATION => {
            ("approve this fix", BUTTON_REVIEW_AND_APPROVE)
        }
        DISMISS_REMEDIATION => ("dismiss this fix", BUTTON_DISMISS),
        UNIFIED_APPROVAL_APPROVE_ACTION_ID => {
            ("approve this workflow's request", playbook::BUTTON_APPROVE)
        }
        UNIFIED_APPROVAL_DISMISS_ACTION_ID => ("dismiss this workflow's request", BUTTON_DISMISS),
        _ => return ConnectPress::to(&format!("use {product_name} from here")),
    };
    ConnectPress::to(purpose).again(WorkspaceConnectRequestAgainKind::Button, button)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::public_note_approval::{
        encode_public_note_approval_value, public_note_text_digest, PublicNoteApprovalValue,
        PublicNoteKind,
    };

    const ID: Uuid = Uuid::from_u128(7);

    fn pressed(action_id: &str, value: &str) -> ConnectPress {
        pressed_button(action_id, value, Some("key"), "OneUptime")
    }

    #[test]
    fn a_move_of_a_record_is_finished_once_they_are_connected() {
        let press = pressed("ResolveAlertEpisode", &ID.to_string());
        assert_eq!(press.purpose, "resolve this alert episode");
        assert_eq!(press.again, None);
        let action = press.pending_action.map(|action| {
            let approval = action.public_note_approval;
            (action.kind, action.event_type, action.event_id, approval)
        });
        let expected = (
            WorkspacePendingActionKind::Resolve,
            "AlertEpisode".to_owned(),
            ID.to_string(),
            None,
        );
        assert_eq!(action, Some(expected));

        let unknown = pressed("MarkAsComplete", "not an id");
        assert_eq!(
            unknown,
            ConnectPress::to("mark this scheduled maintenance event as complete")
        );
    }

    #[test]
    fn a_public_note_is_approved_once_they_are_connected() {
        let value = encode_public_note_approval_value(
            &PublicNoteApprovalValue {
                kind: PublicNoteKind::Incident,
                project_id: ID,
                record_id: ID,
                note_id: ID,
                submitted_at: "2025-12-24T10:00:00.000Z".to_owned(),
                step_id: "step".to_owned(),
                is_final: true,
                is_edit: false,
                text_digest: public_note_text_digest("Payments fail."),
            },
            "key",
        );
        let press = pressed(APPROVE_PUBLIC_NOTE, &value);
        assert_eq!(press.purpose, "approve this public note");
        let action = press.pending_action;
        assert!(
            action.as_ref().is_some_and(|action| {
                action.kind == WorkspacePendingActionKind::ApprovePublicNote
                    && action.event_type == "Incident"
                    && action.public_note_approval.as_deref() == Some(value.as_str())
            }),
            "{action:?}"
        );
        // A value this server did not sign is no approval.
        assert_eq!(pressed(APPROVE_PUBLIC_NOTE, "x").pending_action, None);
    }

    #[test]
    fn what_needs_a_look_is_pressed_again() {
        for (action_id, purpose, button) in [
            (VIEW_REJECT_PUBLIC_NOTE, "reject this public note", "Reject"),
            (
                SUBMIT_APPROVE_SOME,
                "approve this playbook step",
                "Approve Some…",
            ),
            (
                VIEW_APPROVE_REMEDIATION,
                "approve this fix",
                "Review and approve",
            ),
            (
                UNIFIED_APPROVAL_APPROVE_ACTION_ID,
                "approve this workflow's request",
                "Approve",
            ),
            (
                UNIFIED_APPROVAL_DISMISS_ACTION_ID,
                "dismiss this workflow's request",
                "Dismiss",
            ),
            ("SubmitAlertNote", "add a note to this alert", "Add Note"),
        ] {
            let expected =
                ConnectPress::to(purpose).again(WorkspaceConnectRequestAgainKind::Button, button);
            assert_eq!(pressed(action_id, "x"), expected, "{action_id}");
        }
        // An entry of a card's menu is looked for there.
        for (action_id, purpose, entry) in [
            (
                "ViewChangeIncidentSeverity",
                "change the severity of this incident",
                "Change Severity",
            ),
            (
                "SubmitChangeScheduledMaintenanceState",
                "change the state of this maintenance event",
                "Change State",
            ),
            (
                VIEW_PAGE_ABOUT_INCIDENT,
                "page someone about this incident",
                "Page Someone",
            ),
        ] {
            let expected =
                ConnectPress::to(purpose).again(WorkspaceConnectRequestAgainKind::MenuItem, entry);
            assert_eq!(pressed(action_id, "x"), expected, "{action_id}");
        }
        assert_eq!(
            pressed("Other", "x"),
            ConnectPress::to("use OneUptime from here")
        );
    }
}

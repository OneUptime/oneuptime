//! Approve and Dismiss on the message of a workflow's request for approval, pressed in Slack and in
//! Microsoft Teams (#18296): a press goes, with what the button was signed for, to what decides
//! the requests in the Dashboard, as the member the chat account is connected to, and whoever
//! pressed is told what came of it. An account that is not connected decides nothing, nor does a
//! button that this installation did not sign.
//!
//! What decides is tested where the server makes it (`ou-app`), Mattermost's buttons where they are
//! answered (`ou-domain-platform`).

use crate::chat_actions_as_member::{
    bot_keys, message, press, pressed, state, teams_press_of, world, Pressed, CHANNEL, RESPONDER,
    RESPONDER_TEAMS, STRANGER,
};
use crate::router_support::{router, FakeProvider, TestResult};
use async_trait::async_trait;
use axum::http::StatusCode;
use ou_notifications::chat_members::{ChatMember, ChatRefusal};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::workflow_approval::{
    sign_unified_approval_action_payload, WorkflowApprovalPress, WorkflowApprovalPressed,
    WorkflowApprovalPresses, UNIFIED_APPROVAL_APPROVE_ACTION_ID,
    UNIFIED_APPROVAL_DISMISS_ACTION_ID, WORKFLOW_APPROVAL_ENGINE,
};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const KEY: &str = "workflow-requests-signing-key";
const REQUEST: &str = "8d1f6a52-0d7e-4c55-9a3b-5f2f3f1c2b11:ask";
const FINGERPRINT: &str = "f234cfcaec21f161";
const UNVERIFIED: &str = "This button could not be verified, so nothing was decided. Open the workflow in OneUptime instead.";

type Decided = Result<WorkflowApprovalPressed, ChatRefusal>;

/// Stands in for what decides the requests: it keeps who pressed what, and says `decides`.
#[derive(Debug, Default)]
struct Requests {
    pressed: Mutex<Vec<(Uuid, WorkflowApprovalPress)>>,
    decides: Mutex<Option<Decided>>,
}

#[async_trait]
impl WorkflowApprovalPresses for Requests {
    async fn press(&self, member: &ChatMember, press: &WorkflowApprovalPress) -> Decided {
        self.pressed.lock().push((member.user_id, press.clone()));
        let decides = self.decides.lock().take();
        decides.unwrap_or(Ok(WorkflowApprovalPressed::Gone))
    }
}

/// The button that approves [`REQUEST`] or dismisses it, by its id and what it carries, signed
/// with `key`.
fn button(project: Uuid, approve: bool, key: &str) -> (&'static str, String) {
    let (action_id, action) = if approve {
        (UNIFIED_APPROVAL_APPROVE_ACTION_ID, "Approve")
    } else {
        (UNIFIED_APPROVAL_DISMISS_ACTION_ID, "Dismiss")
    };
    let project = project.to_string();
    let value = sign_unified_approval_action_payload(
        WORKFLOW_APPROVAL_ENGINE,
        &project,
        REQUEST,
        action,
        FINGERPRINT,
        key,
    );
    (action_id, value)
}

/// What a press can come to: whether it approves, what is decided, and what `responder`, who
/// pressed, is told.
fn outcomes(responder: Uuid) -> [(bool, Decided, &'static str); 5] {
    let title = || "Deploy 1.5".to_owned();
    let approved = WorkflowApprovalPressed::Approved {
        title: title(),
        received: 1,
        required: 2,
    };
    let was_approved = WorkflowApprovalPressed::WasApproved {
        title: title(),
        by: vec![responder.to_string()],
    };
    let may_not = "You do not have permission to dismiss this workflow's request.";
    [
        (
            true,
            Ok(approved),
            "✅ You approved **Deploy 1.5**: 1 of 2 approvals. Somebody else has to approve it too before the workflow goes on.",
        ),
        (
            false,
            Ok(WorkflowApprovalPressed::Dismissed { title: title() }),
            "↩️ You dismissed **Deploy 1.5**. The workflow goes on at its **Rejected** output.",
        ),
        (
            true,
            Ok(was_approved),
            "**Deploy 1.5** was already approved by Rita Responder.",
        ),
        (
            true,
            Ok(WorkflowApprovalPressed::RanOutOfTime { title: title() }),
            "**Deploy 1.5** ran out of time before enough people approved it, so nothing was decided.",
        ),
        (false, Err(ChatRefusal::Said(may_not.to_owned())), may_not),
    ]
}

/// What the presses of [`outcomes`] hand over, each as `responder`.
fn handed_over(project: Uuid, responder: Uuid) -> Vec<(Uuid, WorkflowApprovalPress)> {
    let press = |approve: bool| WorkflowApprovalPress {
        project_id: project,
        approval_id: REQUEST.to_owned(),
        approve,
        plan_fingerprint: Some(FINGERPRINT.to_owned()),
    };
    let presses = outcomes(responder).map(|(approve, ..)| (responder, press(approve)));
    presses.into()
}

/// Notification Logs name whoever decided, and nobody whose press decided nothing.
fn logged(workspace: &str, channel: &str, responder: Uuid) -> [Pressed; 2] {
    ["approve_workflow_request", "dismiss_workflow_request"].map(|button| {
        (
            format!("User pressed button: {button}"),
            workspace.to_owned(),
            Some(channel.to_owned()),
            Some(responder),
            json!({}),
        )
    })
}

#[tokio::test]
async fn a_request_is_decided_for_whoever_pressed_in_slack() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let requests = Arc::new(Requests::default());
    let app = router(NotificationRouterState {
        token_signing_key: Some(KEY.to_owned()),
        workflow_approvals: Some(Arc::clone(&requests) as _),
        ..state(&world, &slack, None)
    });

    let (approve, signed) = button(world.project, true, KEY);
    let (_, signed_elsewhere) = button(world.project, true, "another-key");
    for (person, action_id, value, told) in [
        (
            STRANGER,
            approve,
            signed,
            "Connect your Slack account to approve this workflow's request",
        ),
        (RESPONDER, approve, signed_elsewhere, UNVERIFIED),
        // A button of another release.
        (
            RESPONDER,
            "unified_approval_postpone",
            String::new(),
            "This button no longer works. Open the record in OneUptime instead.",
        ),
    ] {
        let answer = press(&app, &slack, person, action_id, &value).await?;
        assert_eq!(message(&answer), told, "{action_id}");
    }
    assert!(requests.pressed.lock().is_empty());

    for (approves, decided, told) in outcomes(world.responder) {
        *requests.decides.lock() = Some(decided);
        let (action_id, value) = button(world.project, approves, KEY);
        let answer = press(&app, &slack, RESPONDER, action_id, &value).await?;
        assert_eq!(message(&answer), told.replace("**", ""));
    }
    let handed_over = handed_over(world.project, world.responder);
    assert_eq!(*requests.pressed.lock(), handed_over);
    let logged = logged("Slack", CHANNEL, world.responder);
    assert_eq!(pressed(&world.pool).await?, logged);
    Ok(())
}

#[tokio::test]
async fn a_request_is_decided_for_whoever_pressed_in_teams() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let keys = bot_keys().await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let requests = Arc::new(Requests::default());
    let app = router(NotificationRouterState {
        token_signing_key: Some(KEY.to_owned()),
        workflow_approvals: Some(Arc::clone(&requests) as _),
        ..state(&world, &slack, Some(keys.verifier()))
    });

    let (approve, signed) = button(world.project, true, KEY);
    let (_, signed_elsewhere) = button(world.project, true, "another-key");
    for (person, value, told) in [
        (
            "aad-stranger",
            signed,
            "Please connect your Microsoft Teams account in OneUptime before performing actions.",
        ),
        (RESPONDER_TEAMS, signed_elsewhere, UNVERIFIED),
    ] {
        let data = json!({ "actionId": approve, "actionValue": value });
        let card = teams_press_of(&app, &keys, person, data).await?;
        assert!(card.contains(told), "{person}: {card}");
    }
    assert!(requests.pressed.lock().is_empty());

    for (approves, decided, told) in outcomes(world.responder) {
        *requests.decides.lock() = Some(decided);
        let (action_id, value) = button(world.project, approves, KEY);
        let data = json!({ "actionId": action_id, "actionValue": value });
        let card = teams_press_of(&app, &keys, RESPONDER_TEAMS, data).await?;
        assert!(card.contains(told), "{told}: {card}");
    }
    // The cards of earlier releases carry it under another name.
    let (action_id, value) = button(world.project, true, KEY);
    let data = json!({ "actionId": action_id, "payload": value });
    let card = teams_press_of(&app, &keys, RESPONDER_TEAMS, data).await?;
    let told = "This request was decided or ran out of time more than a day ago, so it can no longer be decided.";
    assert!(card.contains(told), "{card}");

    let mut handed_over = handed_over(world.project, world.responder);
    handed_over.extend(handed_over.first().cloned());
    assert_eq!(*requests.pressed.lock(), handed_over);
    let logged = logged("MicrosoftTeams", "19:channel@thread.tacv2", world.responder);
    assert_eq!(pressed(&world.pool).await?, logged);
    Ok(())
}

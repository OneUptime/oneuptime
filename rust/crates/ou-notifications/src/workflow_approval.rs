//! A workflow's request for approval in Slack, Microsoft Teams and Mattermost: what the Approve
//! and Dismiss of its message carry, and who a press is handed to.
//!
//! A button carries which request it decides and the fingerprint of what its message showed,
//! signed under a key of the installation's own (`ua1.<base64url-json>.<hmac-sha256-base64url>`,
//! as Node's `UnifiedApprovalCardBuilder` signs it). Nothing in it says who may decide: a press is
//! decided as the OneUptime member the chat account is connected to, by what decides the request
//! in the Dashboard ([`WorkflowApprovalPresses`]).

use std::fmt;

use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_base_api::AuthResolver;
use ou_crypto::{constant_time_eq_bytes, derive_purpose_key, hmac_sha256_bytes};
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_model_hooks::feed::member_name;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_members::{
    member_in_project, ChatMember, ChatRefusal, ChatWorkspace, TRY_AGAIN_MESSAGE,
};
use crate::installation_brand::installation_brand;
use crate::record_channels::log::{log_button_press, PressedAt};

/// The Approve button of a request's message, in every chat.
pub const UNIFIED_APPROVAL_APPROVE_ACTION_ID: &str = "unified_approval_approve";
/// The Dismiss button of a request's message, in every chat.
pub const UNIFIED_APPROVAL_DISMISS_ACTION_ID: &str = "unified_approval_dismiss";

/// The engine a workflow's requests are signed for.
pub const WORKFLOW_APPROVAL_ENGINE: &str = "Workflow";
const APPROVE: &str = "Approve";
const DISMISS: &str = "Dismiss";

const TOKEN_PREFIX: &str = "ua1";
const SIGNING_KEY_LABEL: &str = "unified-approval-card-action";
const MAX_SIGNED_PAYLOAD_LENGTH: usize = 1_024;
const MAX_SOURCE_RECORD_ID_LENGTH: usize = 200;
/// The longest fingerprint a button carries.
pub const MAX_FINGERPRINT_LENGTH: usize = 128;

/// What a press is answered with whose button this installation did not sign.
const UNVERIFIED_MESSAGE: &str =
    "This button could not be verified, so nothing was decided. Open the workflow in OneUptime instead.";

/// What a press is answered with whose request is no longer kept, as it is for a day after people
/// could decide it.
const GONE_MESSAGE: &str =
    "This request was decided or ran out of time more than a day ago, so it can no longer be decided.";

/// Whether the button `action_id` decides a workflow's request.
pub fn is_workflow_approval_action(action_id: &str) -> bool {
    matches!(
        action_id,
        UNIFIED_APPROVAL_APPROVE_ACTION_ID | UNIFIED_APPROVAL_DISMISS_ACTION_ID
    )
}

/// Decoded and signature-verified `ua1` approval button payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedApprovalActionPayload {
    /// Unified approval engine (`"Workflow"`, `"AutoRemediation"`, etc.).
    pub engine: String,
    /// Project UUID.
    pub project_id: String,
    /// Approval source record ID.
    pub source_record_id: String,
    /// Decision action (`"Approve"` or `"Dismiss"`).
    pub action: String,
    /// Optional plan fingerprint.
    pub plan_fingerprint: Option<String>,
}

fn sign_encoded_payload(encoded: &str, signing_key: &str) -> String {
    let derived = derive_purpose_key(signing_key, SIGNING_KEY_LABEL);
    let mac = hmac_sha256_bytes(&derived, encoded.as_bytes());
    URL_SAFE_NO_PAD.encode(mac)
}

/// Signs a canonical `ua1.<base64url>.<sig>` approval action token matching
/// `UnifiedApprovalCardBuilder.signActionPayload`.
pub fn sign_unified_approval_action_payload(
    engine: &str,
    project_id: &str,
    source_record_id: &str,
    action: &str,
    plan_fingerprint: &str,
    signing_key: &str,
) -> String {
    let payload_json = json!([
        engine,
        project_id,
        source_record_id,
        action,
        plan_fingerprint
    ])
    .to_string();
    let encoded = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
    let signature = sign_encoded_payload(&encoded, signing_key);
    format!("{TOKEN_PREFIX}.{encoded}.{signature}")
}

/// Verifies a `ua1.<base64url>.<sig>` approval action token matching
/// `UnifiedApprovalCardBuilder.verifyActionPayload`.
pub fn verify_unified_approval_action_payload(
    token: &str,
    signing_key: &str,
) -> Option<VerifiedApprovalActionPayload> {
    if token.is_empty() || token.len() > MAX_SIGNED_PAYLOAD_LENGTH {
        return None;
    }
    let mut parts = token.split('.');
    let (Some(TOKEN_PREFIX), Some(encoded), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if encoded.is_empty() || signature.is_empty() {
        return None;
    }
    let expected = sign_encoded_payload(encoded, signing_key);
    if !constant_time_eq_bytes(expected.as_bytes(), signature.as_bytes()) {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let items: Vec<Value> = serde_json::from_slice(&decoded).ok()?;
    let [engine, project_id, source_record_id, action, plan_fingerprint] = items.as_slice() else {
        return None;
    };
    let engine = engine.as_str()?.to_owned();
    let project_id = project_id.as_str()?.to_owned();
    let source_record_id = source_record_id.as_str()?.to_owned();
    if source_record_id.trim().is_empty() || source_record_id.len() > MAX_SOURCE_RECORD_ID_LENGTH {
        return None;
    }
    let action = action.as_str()?.to_owned();
    if !matches!(action.as_str(), APPROVE | DISMISS) {
        return None;
    }
    let fp = plan_fingerprint.as_str()?;
    if fp.len() > MAX_FINGERPRINT_LENGTH {
        return None;
    }
    Some(VerifiedApprovalActionPayload {
        engine,
        project_id,
        source_record_id,
        action,
        plan_fingerprint: (!fp.is_empty()).then(|| fp.to_owned()),
    })
}

/// What the people of `user_ids` are called, as a sentence says it: "Ada, Bo and Cy". Whoever is
/// not known is left out, and so are all of them where they cannot be read: empty then.
pub async fn people_of(pool: &PgPool, user_ids: &[String]) -> String {
    let ids = user_ids.iter().map(|id| id.trim());
    let ids: Vec<Uuid> = ids.filter_map(|id| Uuid::try_parse(id).ok()).collect();
    if ids.is_empty() {
        return String::new();
    }
    let people = sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
        r#"SELECT "_id", "name", "email" FROM "User" WHERE "_id" = ANY($1)"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await;
    let people = people.unwrap_or_else(|error| {
        tracing::warn!(%error, "Who decided a workflow's request could not be read.");
        Vec::new()
    });
    let known = ids
        .iter()
        .filter_map(|id| people.iter().find(|(person, ..)| person == id));
    let names: Vec<String> = known
        .map(|(_, name, email)| member_name(name.as_deref(), email.as_deref()))
        .filter(|name| !name.is_empty())
        .collect();
    in_a_sentence(&names)
}

fn in_a_sentence(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [others @ .., last] => format!("{} and {last}", others.join(", ")),
    }
}

/// What a press of Approve or Dismiss asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowApprovalPress {
    /// The project the request is in.
    pub project_id: Uuid,
    /// The request, as the workflow engine names it.
    pub approval_id: String,
    /// Whether it is approved; dismissed if not.
    pub approve: bool,
    /// The fingerprint of what the message showed.
    pub plan_fingerprint: Option<String>,
}

impl WorkflowApprovalPress {
    /// What the button that carries `value` asks for; none where this installation did not sign
    /// it for a workflow's request.
    fn read(value: &str, signing_key: &str) -> Option<Self> {
        if signing_key.is_empty() {
            return None;
        }
        let signed = verify_unified_approval_action_payload(value, signing_key)?;
        if signed.engine != WORKFLOW_APPROVAL_ENGINE {
            return None;
        }
        Some(Self {
            project_id: Uuid::try_parse(signed.project_id.trim()).ok()?,
            approval_id: signed.source_record_id,
            approve: signed.action == APPROVE,
            plan_fingerprint: signed.plan_fingerprint,
        })
    }
}

/// What a press came to, of the request called `title`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowApprovalPressed {
    /// They approved it. It has `received` of the `required` approvals now.
    Approved {
        title: String,
        received: u32,
        required: u32,
    },
    /// They dismissed it.
    Dismissed { title: String },
    /// They decided nothing: the people of the IDs in `by` had approved it.
    WasApproved { title: String, by: Vec<String> },
    /// They decided nothing: the person of the ID in `by` had dismissed it.
    WasDismissed { title: String, by: Vec<String> },
    /// They decided nothing: its time was over.
    RanOutOfTime { title: String },
    /// They decided nothing: it is no longer kept.
    Gone,
}

impl WorkflowApprovalPressed {
    /// Who decided the request before the press.
    fn decided_before_by(&self) -> &[String] {
        match self {
            Self::WasApproved { by, .. } | Self::WasDismissed { by, .. } => by,
            _ => &[],
        }
    }

    /// What whoever pressed is told, with `people` as [`people_of`] names those who decided it
    /// before.
    fn words(&self, people: &str) -> MarkdownText {
        let said = FeedMarkdown::builder();
        let before = |title: &str, was: &str| {
            let said = FeedMarkdown::builder().lit("**").text(title).lit(was);
            if people.is_empty() {
                said.lit(".").build()
            } else {
                said.lit(" by ").text(people).lit(".").build()
            }
        };
        match self {
            Self::Approved {
                title,
                received,
                required,
            } if received < required => said
                .lit("✅ You approved **")
                .text(title)
                .lit("**: ")
                .text(&format!("{received} of {required}"))
                .lit(" approvals. Somebody else has to approve it too before the workflow goes on.")
                .build(),
            Self::Approved { title, .. } => said
                .lit("✅ You approved **")
                .text(title)
                .lit("**. The workflow goes on.")
                .build(),
            Self::Dismissed { title } => said
                .lit("↩️ You dismissed **")
                .text(title)
                .lit("**. The workflow goes on at its **Rejected** output.")
                .build(),
            Self::WasApproved { title, .. } => before(title, "** was already approved"),
            Self::WasDismissed { title, .. } => before(title, "** was already dismissed"),
            Self::RanOutOfTime { title } => said
                .lit("**")
                .text(title)
                .lit("** ran out of time before enough people approved it, so nothing was decided.")
                .build(),
            Self::Gone => said.lit(GONE_MESSAGE).build(),
        }
    }
}

/// Decides a workflow's request for whoever pressed a button in a chat, as the Dashboard does.
/// What fills it is the server, which has both the requests and what decides them.
#[async_trait]
pub trait WorkflowApprovalPresses: Send + Sync + fmt::Debug {
    /// `member` pressed `press`. An error is what they are told instead, where they may not or it
    /// failed.
    async fn press(
        &self,
        member: &ChatMember,
        press: &WorkflowApprovalPress,
    ) -> Result<WorkflowApprovalPressed, ChatRefusal>;
}

/// A press of Approve or Dismiss, as a chat tells of it.
#[derive(Debug, Clone, Copy)]
pub struct WorkflowApprovalChatPress<'a> {
    pub workspace: ChatWorkspace<'a>,
    /// Whoever pressed, by their id in the chat.
    pub chat_user_id: &'a str,
    /// The channel, in Microsoft Teams the conversation. None when the chat does not say.
    pub channel_id: Option<&'a str>,
    /// What the button carries.
    pub value: &'a str,
}

/// What whoever pressed is answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowApprovalAnswer {
    Said(MarkdownText),
    /// They connect their account first, in the project the request is in.
    Connect {
        project_id: Uuid,
    },
}

/// Decides the request that `press` is about as the member the chat account is connected to in the
/// request's project. Notification Logs say who decided it, and where they pressed.
///
/// `signing_key` is the installation's own, which the messages are signed with. Without `presses`
/// the press is answered with a request to try again.
pub async fn decide_in_chat(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    signing_key: &str,
    presses: Option<&dyn WorkflowApprovalPresses>,
    press: WorkflowApprovalChatPress<'_>,
) -> WorkflowApprovalAnswer {
    let WorkflowApprovalChatPress {
        workspace,
        chat_user_id,
        channel_id,
        value,
    } = press;
    let said = |text: &str| {
        let text = installation_brand().text(text);
        WorkflowApprovalAnswer::Said(FeedMarkdown::builder().text(&text).build())
    };
    let Some(press) = WorkflowApprovalPress::read(value, signing_key) else {
        return said(UNVERIFIED_MESSAGE);
    };
    let project_id = press.project_id;
    let member = match member_in_project(pool, auth, workspace, project_id, chat_user_id).await {
        Ok(member) => member,
        Err(ChatRefusal::NotConnected) => return WorkflowApprovalAnswer::Connect { project_id },
        Err(refusal) => return said(&refusal.text(workspace)),
    };
    let Some(presses) = presses else {
        return said(TRY_AGAIN_MESSAGE);
    };
    let pressed = match presses.press(&member, &press).await {
        Ok(pressed) => pressed,
        Err(refusal) => return said(&refusal.text(workspace)),
    };
    let button = match pressed {
        WorkflowApprovalPressed::Approved { .. } => Some("approve_workflow_request"),
        WorkflowApprovalPressed::Dismissed { .. } => Some("dismiss_workflow_request"),
        _ => None,
    };
    if let Some(button) = button {
        let pressed_at = PressedAt {
            workspace: workspace.kind(),
            channel_id,
        };
        log_button_press(pool, &member, pressed_at, button, None).await;
    }
    let people = people_of(pool, pressed.decided_before_by()).await;
    WorkflowApprovalAnswer::Said(pressed.words(&people))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

    fn signed(engine: &str, project_id: &str, action: &str) -> String {
        sign_unified_approval_action_payload(
            engine,
            project_id,
            "log-1:appr",
            action,
            "fp123",
            "secret-key",
        )
    }

    #[test]
    fn signed_action_payload_round_trips_and_rejects_tampering() {
        let token = signed("Workflow", PROJECT, "Approve");
        assert!(token.starts_with("ua1."));
        let verified = verify_unified_approval_action_payload(&token, "secret-key");
        assert_eq!(
            verified,
            Some(VerifiedApprovalActionPayload {
                engine: "Workflow".to_owned(),
                project_id: PROJECT.to_owned(),
                source_record_id: "log-1:appr".to_owned(),
                action: "Approve".to_owned(),
                plan_fingerprint: Some("fp123".to_owned()),
            })
        );
        assert!(verify_unified_approval_action_payload(&token, "wrong-key").is_none());
        let tampered = format!("{token}x");
        assert!(verify_unified_approval_action_payload(&tampered, "secret-key").is_none());
    }

    #[test]
    fn a_button_asks_for_what_the_installation_signed_and_nothing_else() {
        for (action, approve) in [("Approve", true), ("Dismiss", false)] {
            let press =
                WorkflowApprovalPress::read(&signed("Workflow", PROJECT, action), "secret-key");
            assert_eq!(
                press,
                Some(WorkflowApprovalPress {
                    project_id: Uuid::try_parse(PROJECT).unwrap_or_default(),
                    approval_id: "log-1:appr".to_owned(),
                    approve,
                    plan_fingerprint: Some("fp123".to_owned()),
                }),
                "{action}"
            );
        }
        // Another key, another kind of approval, a project that is none, an action there is not.
        for (value, key) in [
            (signed("Workflow", PROJECT, "Approve"), "another-key"),
            (signed("Workflow", PROJECT, "Approve"), ""),
            (signed("AutoRemediation", PROJECT, "Approve"), "secret-key"),
            (signed("Workflow", "proj", "Approve"), "secret-key"),
            (signed("Workflow", PROJECT, "Skip"), "secret-key"),
            (String::new(), "secret-key"),
        ] {
            assert_eq!(WorkflowApprovalPress::read(&value, key), None, "{value}");
        }
    }

    /// What whoever pressed is told, for each thing a press can come to.
    #[test]
    fn a_press_is_told_what_happened() {
        let title = || "Deploy *prod*".to_owned();
        let approved = |received, required| WorkflowApprovalPressed::Approved {
            title: title(),
            received,
            required,
        };
        let by = vec!["ada".to_owned()];
        let was_approved = WorkflowApprovalPressed::WasApproved {
            title: title(),
            by: by.clone(),
        };
        let was_dismissed = WorkflowApprovalPressed::WasDismissed {
            title: title(),
            by: by.clone(),
        };
        assert_eq!(was_approved.decided_before_by(), by);
        assert_eq!(was_dismissed.decided_before_by(), by);
        assert!(approved(1, 2).decided_before_by().is_empty());
        for (pressed, people, told) in [
            (
                approved(1, 2),
                "",
                r"✅ You approved **Deploy \*prod\***: 1 of 2 approvals. Somebody else has to approve it too before the workflow goes on.",
            ),
            (
                approved(2, 2),
                "",
                r"✅ You approved **Deploy \*prod\***. The workflow goes on.",
            ),
            (
                WorkflowApprovalPressed::Dismissed { title: title() },
                "",
                r"↩️ You dismissed **Deploy \*prod\***. The workflow goes on at its **Rejected** output.",
            ),
            (
                was_approved.clone(),
                "Ada and Bo",
                r"**Deploy \*prod\*** was already approved by Ada and Bo.",
            ),
            (
                was_approved,
                "",
                r"**Deploy \*prod\*** was already approved.",
            ),
            (
                was_dismissed,
                "Ada",
                r"**Deploy \*prod\*** was already dismissed by Ada.",
            ),
            (
                WorkflowApprovalPressed::RanOutOfTime { title: title() },
                "",
                r"**Deploy \*prod\*** ran out of time before enough people approved it, so nothing was decided.",
            ),
            (WorkflowApprovalPressed::Gone, "", GONE_MESSAGE),
        ] {
            assert_eq!(pressed.words(people).as_str(), told);
        }
        let names = ["Ada", "Bo", "Cy"].map(str::to_owned);
        let said = [0, 1, 2, 3].map(|count| in_a_sentence(&names[..count]));
        assert_eq!(said, ["", "Ada", "Ada and Bo", "Ada, Bo and Cy"]);
    }

    #[test]
    fn a_workflows_buttons_are_told_from_others() {
        assert!(is_workflow_approval_action("unified_approval_approve"));
        assert!(is_workflow_approval_action("unified_approval_dismiss"));
        assert!(!is_workflow_approval_action("ApprovePublicNote"));
    }
}

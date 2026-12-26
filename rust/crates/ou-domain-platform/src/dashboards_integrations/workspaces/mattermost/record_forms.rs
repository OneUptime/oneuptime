//! The forms that a record's message opens in Mattermost: Add Note, Change State, Execute On-Call
//! Policy and Change Severity (Node's `MattermostActions`). What they ask and do is in
//! `ou_notifications::mattermost_record_forms`.

use std::sync::Arc;

use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::PgService;
use ou_notifications::chat_members::{ChatMember, ChatRefusal, ChatWorkspace};
use ou_notifications::mattermost_record_forms::{
    MattermostForm, MattermostOpened, MattermostSent, RecordForms,
};
use ou_notifications::workspace_bot_posts::MattermostPressedAction;
use ou_notifications::PressedAt;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::{platform_origin, product_name};
use super::{member_of_press, open_dialog, record_of, refused, service_of, tell_in_mattermost};
use crate::state::PlatformDomainState;

/// Opens the form that a button asks for, or tells whoever pressed it why not.
pub(super) async fn opened(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: MattermostPressedAction,
    form: MattermostForm,
) -> Response {
    let told = |text: &str| Json(json!({ "ephemeral_text": text })).into_response();
    let asker = match Asker::of(state, pool, payload, &pressed, form).await {
        Ok(asker) => asker,
        Err(refusal) => {
            return told(&refused(state, pool, &pressed, form.kind(), &refusal).await);
        }
    };
    let forms = asker.forms(state, pool);
    let dialog = match form.open(&forms, record_of(&pressed)).await {
        Ok(MattermostOpened::Dialog(dialog)) => dialog,
        Ok(MattermostOpened::Answer(answer)) => return told(&answer),
        Err(refusal) => {
            return told(&refusal.text(ChatWorkspace::Mattermost(&pressed.team_id)));
        }
    };
    let sends = MattermostPressedAction {
        action_id: form.sends().to_owned(),
        ..pressed
    };
    let project_id = asker.member.project_id;
    match open_dialog(state, pool, payload, project_id, &sends, dialog).await {
        Ok(()) => Json(json!({})).into_response(),
        Err(why) => told(&why),
    }
}

/// Does what a form that was sent asks. It stays open with what is wrong in it, or closes. It says
/// nothing as it does, so what whoever sent it has to know is a post that only they see.
pub(super) async fn sent(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: &MattermostPressedAction,
    form: MattermostForm,
) -> Response {
    let answer = match submit(state, pool, payload, pressed, form).await {
        Ok((_, MattermostSent::Wrong(errors))) => json!({ "errors": errors }),
        Ok((_, MattermostSent::NotDone(why))) => json!({ "error": why }),
        Ok((project_id, MattermostSent::Done(told))) => {
            if let Some(told) = told {
                let posted = tell_in_mattermost(state, pool, project_id, payload, &told).await;
                if let Err(error) = posted {
                    tracing::warn!(error, "Could not tell in Mattermost what a form came to.");
                }
            }
            json!({})
        }
        Err(refusal) => {
            json!({ "error": refusal.text(ChatWorkspace::Mattermost(&pressed.team_id)) })
        }
    };
    Json(answer).into_response()
}

/// What the form came to, and the project of its record.
async fn submit(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: &MattermostPressedAction,
    form: MattermostForm,
) -> Result<(Uuid, MattermostSent), ChatRefusal> {
    let asker = Asker::of(state, pool, payload, pressed, form).await?;
    let submission = payload.get("submission").and_then(Value::as_object);
    let fields: Map<String, Value> = submission.cloned().unwrap_or_default();
    let pressed_at = PressedAt {
        workspace: ChatWorkspace::Mattermost(&pressed.team_id).kind(),
        channel_id: payload.get("channel_id").and_then(Value::as_str),
    };
    // Only a direct message's buttons are signed for their channel.
    let is_private = pressed.channel_id.is_some();
    let forms = asker.forms(state, pool);
    let record_id = record_of(pressed);
    let sent = form.submit(&forms, record_id, &fields, pressed_at, is_private);
    Ok((asker.member.project_id, sent.await?))
}

/// Whoever opens a form or sent it, as a member of the project of its record, with what the form
/// is read and written with.
struct Asker {
    member: ChatMember,
    service: Arc<PgService>,
    product_name: String,
    base_url: String,
    products: Option<ServerProducts>,
}

impl Asker {
    async fn of(
        state: &PlatformDomainState,
        pool: &PgPool,
        payload: &Value,
        pressed: &MattermostPressedAction,
        form: MattermostForm,
    ) -> Result<Self, ChatRefusal> {
        let (kind, action) = (form.kind(), form.action());
        let member = member_of_press(state, pool, payload, pressed, kind, &action).await?;
        let products = state.server_products.read().clone();
        Ok(Self {
            member,
            service: service_of(state, pool),
            product_name: product_name(state).await,
            base_url: platform_origin(state),
            products,
        })
    }

    fn forms<'a>(&'a self, state: &'a PlatformDomainState, pool: &'a PgPool) -> RecordForms<'a> {
        RecordForms {
            pool,
            service: &self.service,
            member: &self.member,
            product_name: &self.product_name,
            base_url: Some(&self.base_url),
            products: self.products.as_ref(),
            approvals: state.public_note_approvals.as_deref(),
        }
    }
}

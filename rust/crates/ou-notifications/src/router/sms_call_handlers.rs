//! Handlers of a key pressed on a call.

use super::*;
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use std::sync::Arc;

/// `POST /call/gather-input/{item_id}` (`#13925`): verifies HS256 `OnCallKeypadToken`,
/// verifies per-project/server Twilio signature, enforces single-use token replay guard,
/// and delegates to `state.keypad_handler` (or `StandaloneCallKeypadHandler`).
pub(super) async fn handle_call_gather_input_path(
    State(state): State<Arc<NotificationRouterState>>,
    Path(item_id): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    dispatch_call_gather_input(state, item_id, uri, headers, body).await
}

/// `POST /call/gather-input?itemId=...&token=...` (`#13925`): query-param variant.
pub(super) async fn handle_call_gather_input(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let query_params: Vec<(String, String)> = uri
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let item_id = query_params
        .iter()
        .find(|(k, _)| k == "itemId" || k == "notificationId" || k == "timeline_id")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    if item_id.is_empty() {
        return call_keypad::KeypadPressResponse::forbidden().into_axum_response();
    }
    dispatch_call_gather_input(state, item_id, uri, headers, body).await
}

async fn dispatch_call_gather_input(
    state: Arc<NotificationRouterState>,
    item_id: String,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let original_url = uri.path_and_query().map_or_else(
        || "/call/gather-input".to_owned(),
        |pq| pq.as_str().to_owned(),
    );
    let query_params: Vec<(String, String)> = uri
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let form_params = parse_form_params(&body);
    let signed_urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);

    let mut server_twilio_auth_token = state.twilio_webhook_auth_token.clone();
    if server_twilio_auth_token
        .as_deref()
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        if let Some(store) = &state.data_store {
            if let Ok(cfg) = store.load_server_telephony_config().await {
                server_twilio_auth_token = cfg.twilio_auth_token().map(str::to_owned);
            }
        }
    }

    let req = call_keypad::KeypadPressRequest {
        item_id,
        original_url,
        signed_urls,
        headers,
        query_params,
        form_params,
        keypad_signing_secret: state.keypad_signing_secret.clone(),
        server_twilio_auth_token,
    };

    let response = if let Some(handler) = &state.keypad_handler {
        handler.handle_keypad_press(req).await
    } else {
        call_keypad::StandaloneCallKeypadHandler::with_replay_guard(Arc::clone(
            &state.keypad_replay_guard,
        ))
        .handle_keypad_press(req)
        .await
    };
    response.into_axum_response()
}

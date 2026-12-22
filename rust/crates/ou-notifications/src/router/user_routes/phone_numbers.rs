//! Incoming call policy phone-number search, owned listing, purchase, assignment, and release routes.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DbError};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::router::answers;
use crate::router::auth::{
    refuse_while_product_off, require_authenticated_project_member, tenant_holds_permission_group,
    AuthenticatedProjectCaller, ProjectRouteAccess, INCOMING_CALL_POLICY_READ_PERMISSIONS,
    INCOMING_CALL_POLICY_UPDATE_PERMISSIONS, PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
    PHONE_NUMBER_LOOKUP_REFUSAL_MESSAGE, PROJECT_CALL_SMS_CONFIG_READ_PERMISSIONS,
};
use crate::router::stores::{
    AttachPolicyPhoneNumber, NotificationDataStore, ProjectCallSmsConfigRecord,
};
use crate::router::NotificationRouterState;
use crate::voice_sms::TwilioClient;

use super::*;

const EDIT_INCOMING_CALL_POLICY_REFUSAL_MESSAGE: &str =
    "You do not have permission to edit this incoming call policy.";

/// Ensures the caller holds an UNLABELLED grant in `allowed` (used when a route acts without a
/// target `IncomingCallPolicy` record that can be scoped through `PgService`).
fn assert_holds_unlabelled_permission(
    caller: &AuthenticatedProjectCaller,
    allowed: &[&str],
    refusal: &str,
    request_id: &str,
) -> Result<(), Response> {
    if caller.is_master_admin {
        return Ok(());
    }
    let tenant_key = caller.project_id.to_ascii_lowercase();
    let allowed_now = caller
        .props
        .user_tenant_access_permission
        .get(&tenant_key)
        .is_some_and(|perms| tenant_holds_permission_group(perms, allowed));
    if allowed_now {
        Ok(())
    } else {
        Err(answers::exception_answer(
            ExceptionCode::NotAuthorizedException,
            refusal,
            request_id,
        ))
    }
}

/// Reapplies `IncomingCallPolicy`'s normal update authorization (`assertCanEditIncomingCallPolicy`)
/// including label/owner scoping and block permissions via `PgService::find_one_updatable_by_id`.
async fn assert_can_edit_incoming_call_policy(
    store: &dyn NotificationDataStore,
    caller: &AuthenticatedProjectCaller,
    policy_id: &str,
    request_id: &str,
) -> Result<(), Response> {
    if caller.is_master_admin {
        return Ok(());
    }
    let Some(pg_service) = store.pg_service() else {
        return assert_holds_unlabelled_permission(
            caller,
            INCOMING_CALL_POLICY_UPDATE_PERMISSIONS,
            EDIT_INCOMING_CALL_POLICY_REFUSAL_MESSAGE,
            request_id,
        );
    };
    let Ok(policy_uuid) = Uuid::try_parse(policy_id.trim()) else {
        return Err(answers::exception_answer(
            ExceptionCode::NotAuthorizedException,
            EDIT_INCOMING_CALL_POLICY_REFUSAL_MESSAGE,
            request_id,
        ));
    };
    let Some(table) = find_table("IncomingCallPolicy") else {
        tracing::error!("IncomingCallPolicy table missing from schema metadata");
        return Err(answers::unexplained_answer(request_id));
    };
    let mut scoped_props = caller.props.clone();
    scoped_props.is_multi_tenant_request = false;
    scoped_props.tenant_id = Some(caller.project_id.clone());

    let mut select = Map::new();
    select.insert("_id".to_owned(), Value::Bool(true));

    match pg_service
        .find_one_updatable_by_id(table, policy_uuid, &select, &scoped_props)
        .await
    {
        Ok(Some(_)) => Ok(()),
        Ok(None) | Err(DbError::NotAuthorized(_) | DbError::Forbidden(_)) => {
            Err(answers::exception_answer(
                ExceptionCode::NotAuthorizedException,
                EDIT_INCOMING_CALL_POLICY_REFUSAL_MESSAGE,
                request_id,
            ))
        }
        Err(err) => {
            tracing::error!(
                "Failed to verify IncomingCallPolicy update permission for {policy_id}: {err}"
            );
            Err(answers::unexplained_answer(request_id))
        }
    }
}

// ============================================================================
// Phone Number Management Routes (`/phone-number/*`)
// ============================================================================

fn twilio_client_from_project_config(
    cfg: &ProjectCallSmsConfigRecord,
    base_url_override: Option<String>,
) -> Option<TwilioClient> {
    let sid = cfg.twilio_account_sid.as_deref()?.trim();
    let token = cfg.twilio_auth_token.as_deref()?.trim();
    if sid.is_empty() || token.is_empty() {
        return None;
    }
    let from = cfg
        .twilio_primary_phone_number
        .as_deref()
        .unwrap_or("+10000000000");
    Some(TwilioClient::new(sid, token, from, base_url_override))
}

async fn resolve_twilio_for_config(
    state: &NotificationRouterState,
    project_id: &str,
    config_id: Option<&str>,
    request_id: &str,
) -> Result<Arc<TwilioClient>, Response> {
    if let (Some(store), Some(cfg_id)) = (&state.data_store, config_id) {
        if Uuid::try_parse(cfg_id).is_err() {
            return Err(answers::exception_answer(
                ExceptionCode::BadDataException,
                "Project Call/SMS Config not found for this project",
                request_id,
            ));
        }
        let cfg = match store.find_call_sms_config(cfg_id).await {
            Ok(Some(c)) => c,
            Ok(None) => {
                return Err(answers::exception_answer(
                    ExceptionCode::BadDataException,
                    "Project Call/SMS Config not found for this project",
                    request_id,
                ));
            }
            Err(e) => {
                tracing::error!("Failed to read ProjectCallSMSConfig {cfg_id}: {e}");
                return Err(answers::unexplained_answer(request_id));
            }
        };
        if !cfg.project_id.eq_ignore_ascii_case(project_id) {
            return Err(answers::exception_answer(
                ExceptionCode::BadDataException,
                "Project Call/SMS Config not found for this project",
                request_id,
            ));
        }
        if let Some(client) =
            twilio_client_from_project_config(&cfg, state.twilio_api_base_url_override.clone())
        {
            return Ok(Arc::new(client));
        }
        if let Some(fallback) = &state.twilio_client {
            return Ok(Arc::clone(fallback));
        }
        return Err(answers::exception_answer(
            ExceptionCode::BadDataException,
            "Project Call/SMS Config does not have valid Twilio credentials",
            request_id,
        ));
    }

    if let Some(client) = &state.twilio_client {
        return Ok(Arc::clone(client));
    }
    if let Some(store) = &state.data_store {
        if let Ok(server_cfg) = store.load_server_telephony_config().await {
            if let Some((sid, tok, from)) = server_cfg.twilio_credentials(true) {
                return Ok(Arc::new(TwilioClient::new(
                    sid,
                    tok,
                    from,
                    state.twilio_api_base_url_override.clone(),
                )));
            }
        }
    }

    Err(answers::exception_answer(
        ExceptionCode::BadDataException,
        "Project Call/SMS Config not found",
        request_id,
    ))
}

/// `POST /phone-number/search`: searches available Twilio numbers (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_search(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let access = ProjectRouteAccess {
        required_permission_groups: &[PROJECT_CALL_SMS_CONFIG_READ_PERMISSIONS],
        record_scoped_permission_groups: &[INCOMING_CALL_POLICY_READ_PERMISSIONS],
        require_write: false,
        require_human_user: false,
        permission_refusal: PHONE_NUMBER_LOOKUP_REFUSAL_MESSAGE,
    };
    let caller = match require_authenticated_project_member(
        &state,
        &headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(refusal) => return refusal,
    };

    let Some(country_code) = read_str_field(&body, &["countryCode", "country_code"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "countryCode is required",
            &request_id,
        );
    };
    let area_code = read_str_field(&body, &["areaCode", "area_code"]);
    let config_id = read_str_field(
        &body,
        &["projectCallSMSConfigId", "project_call_sms_config_id"],
    );

    if state.data_store.is_some() && config_id.is_none() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "projectCallSMSConfigId is required. Please configure a project-level Twilio configuration.",
            &request_id,
        );
    }

    let twilio =
        match resolve_twilio_for_config(&state, &caller.project_id, config_id, &request_id).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };

    match twilio
        .search_available_numbers(country_code, area_code)
        .await
    {
        Ok(list) => {
            let available: Vec<Value> = list
                .into_iter()
                .map(|n| {
                    json!({
                        "phoneNumber": n.phone_number,
                        "friendlyName": n.friendly_name,
                        "country": if n.iso_country.is_empty() {
                            country_code.to_ascii_uppercase()
                        } else {
                            n.iso_country
                        },
                    })
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({ "availableNumbers": available })),
            )
                .into_response()
        }
        Err(err) => {
            tracing::error!("Twilio search_available_numbers failed: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

/// `POST /phone-number/list-owned`: lists phone numbers already owned in Twilio (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_list_owned(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let access = ProjectRouteAccess {
        required_permission_groups: &[PROJECT_CALL_SMS_CONFIG_READ_PERMISSIONS],
        record_scoped_permission_groups: &[INCOMING_CALL_POLICY_READ_PERMISSIONS],
        require_write: false,
        require_human_user: false,
        permission_refusal: PHONE_NUMBER_LOOKUP_REFUSAL_MESSAGE,
    };
    let caller = match require_authenticated_project_member(
        &state,
        &headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(refusal) => return refusal,
    };

    let config_id = read_str_field(
        &body,
        &["projectCallSMSConfigId", "project_call_sms_config_id"],
    );
    if state.data_store.is_some() && config_id.is_none() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "projectCallSMSConfigId is required. Please configure a project-level Twilio configuration.",
            &request_id,
        );
    }

    let twilio =
        match resolve_twilio_for_config(&state, &caller.project_id, config_id, &request_id).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };

    match twilio.list_owned_numbers().await {
        Ok(list) => {
            let owned: Vec<Value> = list
                .into_iter()
                .map(|n| {
                    json!({
                        "phoneNumberId": n.sid,
                        "phoneNumber": n.phone_number,
                        "friendlyName": n.friendly_name,
                        "voiceUrl": n.voice_url,
                    })
                })
                .collect();
            (StatusCode::OK, Json(json!({ "ownedNumbers": owned }))).into_response()
        }
        Err(err) => {
            tracing::error!("Twilio list_owned_numbers failed: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

/// `POST /phone-number/purchase`: purchases a phone number and attaches it to an
/// `IncomingCallPolicy` (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_purchase(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let access = ProjectRouteAccess {
        required_permission_groups: &[],
        record_scoped_permission_groups: &[INCOMING_CALL_POLICY_UPDATE_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
    };
    let caller = match require_authenticated_project_member(
        &state,
        &headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(refusal) => return refusal,
    };
    if let Err(refusal) = refuse_while_product_off(&state, ProductKey::OnCall, &request_id).await {
        return refusal;
    }

    let Some(phone_number) = read_str_field(&body, &["phoneNumber", "phone_number"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "phoneNumber is required",
            &request_id,
        );
    };
    let policy_id = read_str_field(&body, &["incomingCallPolicyId", "incoming_call_policy_id"]);
    // Always construct the voice webhook URL from the server's own public base URL
    // (Node `PhoneNumber.ts:749,932`) — never trust a caller-supplied `voiceUrl`.
    let voice_url = format!(
        "{}/notification/incoming-call/voice",
        state.twilio_public_base_url.trim_end_matches('/')
    );

    let mut config_id_for_persist: Option<String> = None;
    let mut validated_policy_id: Option<String> = None;

    if let Some(store) = &state.data_store {
        let Some(pid) = policy_id else {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "incomingCallPolicyId is required",
                &request_id,
            );
        };
        if Uuid::try_parse(pid).is_err() {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "incomingCallPolicyId is not valid",
                &request_id,
            );
        }
        let policy = match store.find_incoming_call_policy(pid).await {
            Ok(Some(p)) if p.project_id.eq_ignore_ascii_case(&caller.project_id) => p,
            Ok(_) => {
                return answers::exception_answer(
                    ExceptionCode::BadDataException,
                    "Incoming call policy not found",
                    &request_id,
                );
            }
            Err(e) => {
                tracing::error!("Failed to load IncomingCallPolicy {pid}: {e}");
                return answers::unexplained_answer(&request_id);
            }
        };
        if let Err(refusal) =
            assert_can_edit_incoming_call_policy(store.as_ref(), &caller, &policy.id, &request_id)
                .await
        {
            return refusal;
        }
        if store
            .is_phone_number_attached(phone_number)
            .await
            .unwrap_or(false)
        {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "This phone number is already attached to an incoming call policy. Release it before attaching it again.",
                &request_id,
            );
        }
        config_id_for_persist = policy.project_call_sms_config_id;
        validated_policy_id = Some(policy.id);
    } else if let Err(refusal) = assert_holds_unlabelled_permission(
        &caller,
        INCOMING_CALL_POLICY_UPDATE_PERMISSIONS,
        PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
        &request_id,
    ) {
        return refusal;
    }

    let twilio = match resolve_twilio_for_config(
        &state,
        &caller.project_id,
        config_id_for_persist.as_deref(),
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let purchased = match twilio.purchase_number(phone_number, Some(&voice_url)).await {
        Ok(p) => p,
        Err(err) => {
            tracing::error!("Twilio purchase_number failed: {err}");
            return answers::unexplained_answer(&request_id);
        }
    };

    let mut attached_row_id: Option<String> = None;
    if let (Some(store), Some(pid), Some(cid)) = (
        &state.data_store,
        validated_policy_id.as_deref(),
        config_id_for_persist.as_deref(),
    ) {
        match store
            .attach_policy_phone_number(&AttachPolicyPhoneNumber {
                project_id: &caller.project_id,
                policy_id: pid,
                config_id: cid,
                phone_number: &purchased.phone_number,
                provider_phone_number_id: &purchased.sid,
                country_code: read_str_field(&body, &["countryCode", "country_code"]),
                area_code: read_str_field(&body, &["areaCode", "area_code"]),
                actor_user_id: Some(&caller.user_id),
            })
            .await
        {
            Ok(row_id) => attached_row_id = Some(row_id),
            Err(err) => {
                tracing::error!(
                    "Failed to persist purchased number {} ({}), rolling back: {err}",
                    purchased.phone_number,
                    purchased.sid
                );
                let _ = twilio.release_number(&purchased.sid).await;
                return answers::unexplained_answer(&request_id);
            }
        }
    }

    let mut out = json!({
        "success": true,
        "phoneNumberId": purchased.sid,
        "phoneNumber": purchased.phone_number,
    });
    if let Some(row_id) = attached_row_id {
        out["incomingCallPolicyPhoneNumberId"] = json!(row_id);
    }
    (StatusCode::OK, Json(out)).into_response()
}

/// `POST /phone-number/assign-existing`: attaches an already-owned Twilio phone number to an
/// `IncomingCallPolicy` (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_assign_existing(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let access = ProjectRouteAccess {
        required_permission_groups: &[],
        record_scoped_permission_groups: &[INCOMING_CALL_POLICY_UPDATE_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
    };
    let caller = match require_authenticated_project_member(
        &state,
        &headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(refusal) => return refusal,
    };
    if let Err(refusal) = refuse_while_product_off(&state, ProductKey::OnCall, &request_id).await {
        return refusal;
    }

    let Some(phone_number_id) = read_str_field(&body, &["phoneNumberId", "phone_number_id"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "phoneNumberId is required",
            &request_id,
        );
    };
    let Some(phone_number) = read_str_field(&body, &["phoneNumber", "phone_number"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "phoneNumber is required",
            &request_id,
        );
    };
    let Some(policy_id) =
        read_str_field(&body, &["incomingCallPolicyId", "incoming_call_policy_id"])
    else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "incomingCallPolicyId is required",
            &request_id,
        );
    };
    if Uuid::try_parse(policy_id).is_err() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "incomingCallPolicyId is not valid",
            &request_id,
        );
    }

    let Some(store) = &state.data_store else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Incoming call policy store not configured",
            &request_id,
        );
    };

    let policy = match store.find_incoming_call_policy(policy_id).await {
        Ok(Some(p)) if p.project_id.eq_ignore_ascii_case(&caller.project_id) => p,
        Ok(_) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "Incoming call policy not found",
                &request_id,
            );
        }
        Err(e) => {
            tracing::error!("Failed to load IncomingCallPolicy {policy_id}: {e}");
            return answers::unexplained_answer(&request_id);
        }
    };
    if let Err(refusal) =
        assert_can_edit_incoming_call_policy(store.as_ref(), &caller, &policy.id, &request_id).await
    {
        return refusal;
    }
    let Some(config_id) = policy.project_call_sms_config_id.as_deref() else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Project Call/SMS Config not found",
            &request_id,
        );
    };
    if store
        .is_phone_number_attached(phone_number)
        .await
        .unwrap_or(false)
    {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "This phone number is already attached to an incoming call policy. Release it before attaching it again.",
            &request_id,
        );
    }

    match store
        .attach_policy_phone_number(&AttachPolicyPhoneNumber {
            project_id: &caller.project_id,
            policy_id: &policy.id,
            config_id,
            phone_number,
            provider_phone_number_id: phone_number_id,
            country_code: None,
            area_code: None,
            actor_user_id: Some(&caller.user_id),
        })
        .await
    {
        Ok(row_id) => (
            StatusCode::OK,
            Json(json!({
                "success": true,
                "phoneNumberId": phone_number_id,
                "phoneNumber": phone_number,
                "incomingCallPolicyPhoneNumberId": row_id,
            })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!("Failed to attach existing number to policy: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

/// `DELETE /phone-number/release/{incomingCallPolicyId}` (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_release_by_policy(
    State(state): State<Arc<NotificationRouterState>>,
    Path(policy_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    release_policy_numbers(state, headers, &policy_id, None).await
}

/// `DELETE /phone-number/release/{incomingCallPolicyId}/{incomingCallPolicyPhoneNumberId}`.
pub(crate) async fn handle_phone_number_release_by_policy_and_number(
    State(state): State<Arc<NotificationRouterState>>,
    Path((policy_id, phone_number_row_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    release_policy_numbers(state, headers, &policy_id, Some(&phone_number_row_id)).await
}

async fn release_policy_numbers(
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    policy_id: &str,
    phone_number_row_id: Option<&str>,
) -> Response {
    let request_id = answers::request_id(&headers);
    let access = ProjectRouteAccess {
        required_permission_groups: &[],
        record_scoped_permission_groups: &[INCOMING_CALL_POLICY_UPDATE_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
    };
    let caller =
        match require_authenticated_project_member(&state, &headers, None, &access, &request_id)
            .await
        {
            Ok(c) => c,
            Err(refusal) => return refusal,
        };
    if let Err(refusal) = refuse_while_product_off(&state, ProductKey::OnCall, &request_id).await {
        return refusal;
    }

    if Uuid::try_parse(policy_id).is_err() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "incomingCallPolicyId is not valid",
            &request_id,
        );
    }
    if let Some(row_id) = phone_number_row_id {
        if Uuid::try_parse(row_id).is_err() {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "incomingCallPolicyPhoneNumberId is not valid",
                &request_id,
            );
        }
    }

    let Some(store) = &state.data_store else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Incoming call policy not found",
            &request_id,
        );
    };

    let policy = match store.find_incoming_call_policy(policy_id).await {
        Ok(Some(p)) if p.project_id.eq_ignore_ascii_case(&caller.project_id) => p,
        Ok(_) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "Incoming call policy not found",
                &request_id,
            );
        }
        Err(e) => {
            tracing::error!("Failed to load IncomingCallPolicy {policy_id}: {e}");
            return answers::unexplained_answer(&request_id);
        }
    };
    if let Err(refusal) =
        assert_can_edit_incoming_call_policy(store.as_ref(), &caller, &policy.id, &request_id).await
    {
        return refusal;
    }

    let rows = match store.list_policy_phone_numbers(&policy.id).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                error = %err,
                policy_id = %policy.id,
                "Failed to list IncomingCallPolicyPhoneNumber rows before release"
            );
            return answers::unexplained_answer(&request_id);
        }
    };
    let targets: Vec<_> = match phone_number_row_id {
        Some(target_id) => rows
            .into_iter()
            .filter(|r| r.id.eq_ignore_ascii_case(target_id))
            .collect(),
        None => rows,
    };

    for row in &targets {
        if let Some(provider_sid) = row
            .call_provider_phone_number_id
            .as_deref()
            .filter(|sid| !sid.trim().is_empty())
        {
            let cfg_id = row
                .project_call_sms_config_id
                .as_deref()
                .or(policy.project_call_sms_config_id.as_deref());
            let twilio = match resolve_twilio_for_config(
                &state,
                &caller.project_id,
                cfg_id,
                &request_id,
            )
            .await
            {
                Ok(client) => client,
                Err(resp) => {
                    tracing::error!(
                        policy_id = %policy.id,
                        phone_number_row_id = %row.id,
                        provider_sid,
                        "Cannot release provider number because Twilio config could not be resolved"
                    );
                    return resp;
                }
            };
            if let Err(err) = twilio.release_number(provider_sid).await {
                tracing::error!("Failed to release provider number {provider_sid}: {err}");
                return answers::unexplained_answer(&request_id);
            }
        }
        if let Err(err) = store.delete_policy_phone_number(&row.id).await {
            tracing::error!(
                error = %err,
                policy_id = %policy.id,
                phone_number_row_id = %row.id,
                "Failed to delete IncomingCallPolicyPhoneNumber after releasing Twilio number"
            );
            return answers::unexplained_answer(&request_id);
        }
    }

    if targets.is_empty() && phone_number_row_id.is_none() {
        if let Some(provider_sid) = policy
            .call_provider_phone_number_id
            .as_deref()
            .filter(|sid| !sid.trim().is_empty())
        {
            let twilio = match resolve_twilio_for_config(
                &state,
                &caller.project_id,
                policy.project_call_sms_config_id.as_deref(),
                &request_id,
            )
            .await
            {
                Ok(client) => client,
                Err(resp) => {
                    tracing::error!(
                        policy_id = %policy.id,
                        provider_sid,
                        "Cannot release legacy provider number because Twilio config could not be resolved"
                    );
                    return resp;
                }
            };
            if let Err(err) = twilio.release_number(provider_sid).await {
                tracing::error!("Failed to release legacy number {provider_sid}: {err}");
                return answers::unexplained_answer(&request_id);
            }
        }
        if let Err(err) = store.clear_legacy_policy_phone_number(&policy.id).await {
            tracing::error!(
                error = %err,
                policy_id = %policy.id,
                "Failed to clear legacy IncomingCallPolicy phone number after releasing Twilio number"
            );
            return answers::unexplained_answer(&request_id);
        }
    }

    (StatusCode::OK, Json(json!({ "success": true }))).into_response()
}

/// `POST /phone-number/release` — body-based release for authenticated project members.
pub(crate) async fn handle_phone_number_release_post(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let access = ProjectRouteAccess {
        required_permission_groups: &[],
        record_scoped_permission_groups: &[INCOMING_CALL_POLICY_UPDATE_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
    };
    let caller = match require_authenticated_project_member(
        &state,
        &headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(refusal) => return refusal,
    };
    if let Err(refusal) = refuse_while_product_off(&state, ProductKey::OnCall, &request_id).await {
        return refusal;
    }

    if let Some(policy_id) =
        read_str_field(&body, &["incomingCallPolicyId", "incoming_call_policy_id"])
    {
        let row_id = read_str_field(
            &body,
            &[
                "incomingCallPolicyPhoneNumberId",
                "incoming_call_policy_phone_number_id",
            ],
        );
        return release_policy_numbers(state, headers, policy_id, row_id).await;
    }

    // Releasing by raw provider SID without a target policy requires an unlabelled update grant.
    if let Err(refusal) = assert_holds_unlabelled_permission(
        &caller,
        INCOMING_CALL_POLICY_UPDATE_PERMISSIONS,
        PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
        &request_id,
    ) {
        return refusal;
    }

    let Some(sid) = read_str_field(&body, &["phoneNumberId", "incoming_number_sid"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "incomingCallPolicyId or phoneNumberId is required",
            &request_id,
        );
    };
    let config_id = read_str_field(
        &body,
        &["projectCallSMSConfigId", "project_call_sms_config_id"],
    );
    let twilio =
        match resolve_twilio_for_config(&state, &caller.project_id, config_id, &request_id).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };
    match twilio.release_number(sid).await {
        Ok(released) => (
            StatusCode::OK,
            Json(json!({ "success": released, "released": released })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!("Twilio release_number failed: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

/// `POST /phone-number/internal/release` — cluster-key-only internal number release route.
pub(crate) async fn handle_phone_number_internal_release(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Some(sid) = read_str_field(&body, &["phoneNumberId", "incoming_number_sid"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "phoneNumberId is required",
            &request_id,
        );
    };
    let Some(twilio) = &state.twilio_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Twilio client not configured",
            &request_id,
        );
    };
    match twilio.release_number(sid).await {
        Ok(released) => (StatusCode::OK, Json(json!({ "success": released }))).into_response(),
        Err(err) => {
            tracing::error!("Internal phone number release failed: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

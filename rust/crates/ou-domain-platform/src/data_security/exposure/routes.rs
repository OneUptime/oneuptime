//! `POST /security-case/:id/exposure-assessment` and `POST /security-case/:id/exposure-assessment/assess`
//! (of Node's `DataSecurityAPI.ts` at `9d77202ce4e`, #10377): a security case's exposure
//! assessment - what plain code works out, for the case's readers who may read the store and its
//! findings too - and its start, by a person who may edit the case. Nothing here sends anything
//! anywhere.
//!
//! A person who may change it also says where the people the data is about live
//! (`.../exposure-assessment/people`) and whether the organization holds the data for another
//! (`.../exposure-assessment/held-for`), reads the store's own access logs for the window
//! (`.../exposure-assessment/read-logs`), asks OneUptime AI to write it up
//! (`.../exposure-assessment/draft`) and writes a part in their own words
//! (`.../exposure-assessment/edit`).

use super::assessment::{
    assess, draft_for_person, edit_part, read, read_logs_for_person, set_data_held_for_person,
    set_people_places_for_person, Desk,
};
use super::stored::DraftPart;
use crate::security_data::{DS_ASSESS_EXPOSURE, EXPOSURE_ASSESSMENT};
use crate::served_route::{answer, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::unserved::Unserved;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::Response;
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::DbError;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Who may start an assessment: who may edit the case (`EXPOSURE_ASSESSMENT_CHANGE_PERMISSIONS`);
/// the start then holds them to reading the store and its findings too.
static ASSESS_GUARD: Unserved = DS_ASSESS_EXPOSURE;

/// `readId`: the path's case, refused as Node refused a malformed one.
fn case_id(params: &HashMap<String, String>) -> Result<Uuid, DbError> {
    params
        .get("caseId")
        .map(String::as_str)
        .filter(|id| is_js_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::BadData("Not found.".to_string()))
}

/// The store a person picks for a case about more than one (`{ dataStoreId? }`): none, or an id.
fn picked_store(body: &Value) -> Result<Option<Uuid>, DbError> {
    match body.get("dataStoreId") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if is_js_uuid(id) => Uuid::parse_str(id)
            .map(Some)
            .map_err(|_| DbError::BadData(PICK_BY_ID_MESSAGE.to_string())),
        Some(_) => Err(DbError::BadData(PICK_BY_ID_MESSAGE.to_string())),
    }
}

/// What a store picked by anything but its id is refused with.
const PICK_BY_ID_MESSAGE: &str = "Say which data store to assess by its ID.";

fn desk(call: &Call) -> Desk<'_> {
    Desk {
        service: &call.service,
        pool: &call.pool,
        clickhouse: call.clickhouse.as_ref(),
        dashboard: &call.dashboard,
        clouds: call.clouds.as_deref(),
        secrets: (call.secrets.0.as_str(), call.secrets.1.as_deref()),
        project_id: call.project_id,
        now: call.now,
    }
}

/// `/security-case/:id/exposure-assessment`: the assessment as the caller may read it.
pub(crate) async fn read_assessment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&EXPOSURE_ASSESSMENT, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = match case_id(&params) {
        Ok(security_case_id) => read(&desk(&call), security_case_id, &call.props).await,
        Err(error) => Err(error),
    };
    answer(result, request_id_of(&headers))
}

/// `/security-case/:id/exposure-assessment/assess`: a person starts the assessment, of the one
/// store the case is about or the one they pick.
pub(crate) async fn assess_exposure(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&ASSESS_GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        // The body is read before the path, as Node read them.
        let data_store_id = picked_store(&call.body)?;
        let security_case_id = case_id(&params)?;
        assess(&desk(&call), security_case_id, &call.props, data_store_id).await
    }
    .await;
    answer(result, request_id_of(&headers))
}

/// `/security-case/:id/exposure-assessment/draft`: OneUptime AI writes the assessment up, every
/// part a person edited kept as written. A server without OneUptime AI refuses it as not served.
pub(crate) async fn draft_exposure(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&ASSESS_GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let Some(llm) = state.project_llm.clone() else {
        return ASSESS_GUARD
            .answer_with_state(&state, &headers, &params, &call.body)
            .await;
    };
    let result = match case_id(&params) {
        Ok(security_case_id) => {
            draft_for_person(&desk(&call), llm.as_ref(), security_case_id, &call.props).await
        }
        Err(error) => Err(error),
    };
    answer(result, request_id_of(&headers))
}

/// What a part to save is refused with when it is not one of the assessment's, or has no words.
const EDIT_MESSAGE: &str = "Say which part of the assessment to save, and its words.";

/// The part and the words a person saves (`{ part, markdown }`).
fn edited(body: &Value) -> Result<(DraftPart, &str), DbError> {
    let part = body
        .get("part")
        .and_then(Value::as_str)
        .and_then(DraftPart::parse);
    let markdown = body.get("markdown").and_then(Value::as_str);
    match (part, markdown) {
        (Some(part), Some(markdown)) => Ok((part, markdown)),
        _ => Err(DbError::BadData(EDIT_MESSAGE.to_string())),
    }
}

/// `/security-case/:id/exposure-assessment/edit`: one part, in a person's own words - theirs from
/// then on, never drafted again.
pub(crate) async fn edit_exposure(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&ASSESS_GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        // The body is read before the path, as Node read them.
        let (part, markdown) = edited(&call.body)?;
        let security_case_id = case_id(&params)?;
        edit_part(&desk(&call), security_case_id, &call.props, part, markdown).await
    }
    .await;
    answer(result, request_id_of(&headers))
}

/// What a list of places is refused with when it is none.
const PLACES_MESSAGE: &str = "Say where the people the data is about live, as a list of places.";

/// What an answer of whose data it is is refused with when it is neither yes, no nor none.
const HELD_FOR_MESSAGE: &str = "Say whether your organization holds this data for another organization: true, false, or null to take the answer back.";

/// `/security-case/:id/exposure-assessment/people`: `{ places }`, none to take the answer back.
pub(crate) async fn people_places(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&ASSESS_GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        let places = call
            .body
            .get("places")
            .and_then(Value::as_array)
            .ok_or_else(|| DbError::BadData(PLACES_MESSAGE.to_string()))?;
        let security_case_id = case_id(&params)?;
        set_people_places_for_person(&desk(&call), security_case_id, &call.props, places).await
    }
    .await;
    answer(result, request_id_of(&headers))
}

/// `/security-case/:id/exposure-assessment/held-for`: `{ forAnother: true | false }`, null to
/// take the answer back.
pub(crate) async fn data_held_for(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&ASSESS_GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        let for_another = call.body.get("forAnother");
        if !matches!(for_another, Some(Value::Bool(_) | Value::Null)) {
            return Err(DbError::BadData(HELD_FOR_MESSAGE.to_string()));
        }
        let security_case_id = case_id(&params)?;
        set_data_held_for_person(&desk(&call), security_case_id, &call.props, for_another).await
    }
    .await;
    answer(result, request_id_of(&headers))
}

/// `/security-case/:id/exposure-assessment/read-logs`: reads the store's own server access logs
/// for the exposure window (#10951), keeps what they show on the case, and returns the updated
/// assessment.
pub(crate) async fn read_logs(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&ASSESS_GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = match case_id(&params) {
        Ok(security_case_id) => {
            read_logs_for_person(&desk(&call), security_case_id, &call.props).await
        }
        Err(error) => Err(error),
    };
    answer(result, request_id_of(&headers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_store_is_picked_by_its_id_or_not_at_all() {
        let id = "00000000-0000-4000-8000-000000000001";
        assert_eq!(picked_store(&json!({})).ok(), Some(None));
        assert_eq!(
            picked_store(&json!({ "dataStoreId": null })).ok(),
            Some(None)
        );
        assert_eq!(
            picked_store(&json!({ "dataStoreId": id })).ok(),
            Some(Uuid::parse_str(id).ok())
        );
        for wrong in [json!("Example Store"), json!(7), json!([id])] {
            assert!(matches!(
                picked_store(&json!({ "dataStoreId": wrong })),
                Err(DbError::BadData(message)) if message == PICK_BY_ID_MESSAGE
            ));
        }
    }

    #[test]
    fn a_part_is_saved_by_its_key_with_its_words() {
        assert_eq!(
            edited(&json!({ "part": "regulatorNotice", "markdown": "To the regulator." })).ok(),
            Some((DraftPart::RegulatorNotice, "To the regulator."))
        );
        // An empty part is saved too: it takes the part out.
        assert_eq!(
            edited(&json!({ "part": "ownerNotice", "markdown": "" })).ok(),
            Some((DraftPart::OwnerNotice, ""))
        );
        for wrong in [
            json!({ "part": "closingNote", "markdown": "Words." }),
            json!({ "part": "explanation" }),
            json!({ "part": "explanation", "markdown": 7 }),
            json!({ "markdown": "Words." }),
            json!("explanation"),
        ] {
            assert!(matches!(
                edited(&wrong),
                Err(DbError::BadData(message)) if message == EDIT_MESSAGE
            ));
        }
    }

    #[test]
    fn a_malformed_case_is_not_found() {
        let id = "00000000-0000-4000-8000-000000000002";
        let params = |id: &str| HashMap::from([("caseId".to_string(), id.to_string())]);
        assert_eq!(case_id(&params(id)).ok(), Uuid::parse_str(id).ok());
        assert!(matches!(
            case_id(&params("not-a-case")),
            Err(DbError::BadData(message)) if message == "Not found."
        ));
        assert!(case_id(&HashMap::new()).is_err());
    }
}

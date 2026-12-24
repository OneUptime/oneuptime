//! What a session replay route reads from its request's body, refused in the words Node refused
//! it in (`readObjectIdFromBody` and its neighbours in `TelemetryAPI.ts`).

use super::*;

/// Maximum session ids one `/summaries` or `/resolve` request may ask about
/// (`MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE`).
const MAX_SESSION_IDS: usize = 200;
/// Maximum length of a session id (`MAX_SESSION_REPLAY_SESSION_ID_LENGTH`), as JavaScript counts
/// it: in UTF-16 code units.
const MAX_SESSION_ID_LENGTH: usize = 128;

/// The id `text` spells, in lower case, as ids are stored: only the form with hyphens is one
/// (`ObjectID.isValidUUID`).
fn object_id(text: &str) -> Option<String> {
    (text.len() == 36)
        .then(|| Uuid::parse_str(text).ok())
        .flatten()
        .map(|id| id.to_string())
}

/// An id the request must carry (`readObjectIdFromBody`).
pub(crate) fn read_object_id(
    body: &Map<String, Value>,
    key: &str,
) -> Result<String, AnalyticsApiError> {
    let text = body
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData(format!("{key} is required")))?;
    object_id(text).ok_or_else(|| AnalyticsApiError::BadData(format!("{key} is not a valid id")))
}

/// An id the request may leave out (`readOptionalObjectIdFromBody`).
pub(super) fn read_optional_object_id(
    body: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, AnalyticsApiError> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(value) => value
            .as_str()
            .and_then(object_id)
            .map(Some)
            .ok_or_else(|| AnalyticsApiError::BadData(format!("{key} is not a valid id"))),
    }
}

/// The session the request is about (`readSessionIdFromBody`).
pub(super) fn read_session_id(body: &Map<String, Value>) -> Result<String, AnalyticsApiError> {
    let session_id = body
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("sessionId is required".into()))?;
    if is_too_long(session_id) {
        return Err(AnalyticsApiError::BadData(format!(
            "sessionId must be at most {MAX_SESSION_ID_LENGTH} characters."
        )));
    }
    Ok(session_id.to_string())
}

/// The sessions the request is about, each once, in the order asked (`readSessionIdsFromBody`).
/// The most one request may ask about is counted before the repeated ones are dropped.
pub(super) fn read_session_ids(
    body: &Map<String, Value>,
) -> Result<Vec<String>, AnalyticsApiError> {
    let bad = |message: String| Err(AnalyticsApiError::BadData(message));
    let asked = match body.get("sessionIds").and_then(Value::as_array) {
        Some(asked) if !asked.is_empty() => asked,
        _ => return bad("sessionIds must be a non-empty array".into()),
    };
    if asked.len() > MAX_SESSION_IDS {
        return bad(format!(
            "sessionIds must contain at most {MAX_SESSION_IDS} ids"
        ));
    }
    let mut session_ids: Vec<String> = Vec::with_capacity(asked.len());
    for value in asked {
        let Some(session_id) = value.as_str().filter(|id| !id.is_empty()) else {
            return bad("Every sessionId must be a non-empty string".into());
        };
        if is_too_long(session_id) {
            return bad(format!(
                "Every sessionId must be at most {MAX_SESSION_ID_LENGTH} characters."
            ));
        }
        if !session_ids.iter().any(|seen| seen == session_id) {
            session_ids.push(session_id.to_string());
        }
    }
    Ok(session_ids)
}

/// How many rows the request asks for (`readLimitFromBody`): `usual` when it does not say, and
/// never more than `most`.
pub(super) fn read_limit(
    body: &Map<String, Value>,
    usual: u32,
    most: u32,
) -> Result<u32, AnalyticsApiError> {
    match body.get("limit") {
        None | Some(Value::Null) => Ok(usual),
        Some(limit) => limit
            .as_f64()
            .filter(|limit| limit.fract() == 0.0 && *limit >= 1.0)
            .map(|limit| (limit as u32).min(most))
            .ok_or_else(|| {
                AnalyticsApiError::BadData(format!(
                    "limit must be a whole number between 1 and {most}"
                ))
            }),
    }
}

fn is_too_long(session_id: &str) -> bool {
    session_id.encode_utf16().count() > MAX_SESSION_ID_LENGTH
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "a0a0a0a0-1111-4222-8333-444444444444";

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn refusal<T>(read: Result<T, AnalyticsApiError>) -> Option<String> {
        read.err().map(|error| error.to_string())
    }

    #[test]
    fn an_id_is_required_and_has_to_be_one() {
        let read = |value: Value| read_object_id(&body(value), "rumApplicationId");
        assert_eq!(
            read(json!({ "rumApplicationId": APP.to_uppercase() }))
                .ok()
                .as_deref(),
            Some(APP)
        );
        for missing in [
            json!({}),
            json!({ "rumApplicationId": null }),
            json!({ "rumApplicationId": "" }),
            json!({ "rumApplicationId": [APP] }),
            json!({ "rumApplicationIds": [APP] }),
        ] {
            assert_eq!(
                refusal(read(missing.clone())).as_deref(),
                Some("rumApplicationId is required"),
                "{missing}"
            );
        }
        for malformed in ["nope", " ", "a0a0a0a0111142228333444444444444"] {
            assert_eq!(
                refusal(read(json!({ "rumApplicationId": malformed }))).as_deref(),
                Some("rumApplicationId is not a valid id"),
                "{malformed}"
            );
        }
    }

    #[test]
    fn an_optional_id_may_be_left_out_but_not_malformed() {
        let read = |value: Value| read_optional_object_id(&body(value), "viewId");
        for absent in [
            json!({}),
            json!({ "viewId": null }),
            json!({ "viewId": "" }),
        ] {
            assert!(matches!(read(absent), Ok(None)));
        }
        assert!(matches!(read(json!({ "viewId": APP })), Ok(Some(id)) if id == APP));
        for malformed in [json!({ "viewId": "nope" }), json!({ "viewId": 7 })] {
            assert_eq!(
                refusal(read(malformed)).as_deref(),
                Some("viewId is not a valid id")
            );
        }
    }

    #[test]
    fn a_limit_is_a_whole_number_up_to_the_most_a_read_answers() {
        let read = |value: Value| read_limit(&body(value), 50, 200);
        for (asked, limit) in [
            (json!({}), 50),
            (json!({ "limit": null }), 50),
            (json!({ "limit": 1 }), 1),
            (json!({ "limit": 7.0 }), 7),
            (json!({ "limit": 200 }), 200),
            (json!({ "limit": 5_000_000_000_u64 }), 200),
        ] {
            assert_eq!(read(asked.clone()).ok(), Some(limit), "{asked}");
        }
        for wrong in [json!(0), json!(-1), json!(1.5), json!("10"), json!([10])] {
            assert_eq!(
                refusal(read(json!({ "limit": wrong }))).as_deref(),
                Some("limit must be a whole number between 1 and 200"),
                "{wrong}"
            );
        }
    }

    #[test]
    fn session_ids_are_bounded_and_kept_as_they_are_asked() {
        assert_eq!(
            read_session_id(&body(json!({ "sessionId": " s-1" })))
                .ok()
                .as_deref(),
            Some(" s-1")
        );
        assert_eq!(
            refusal(read_session_id(&body(json!({ "sessionId": 1 })))).as_deref(),
            Some("sessionId is required")
        );
        let long = "é".repeat(129);
        assert!(read_session_id(&body(json!({ "sessionId": "é".repeat(128) }))).is_ok());
        assert_eq!(
            refusal(read_session_id(&body(json!({ "sessionId": long })))).as_deref(),
            Some("sessionId must be at most 128 characters.")
        );

        let read = |value: Value| read_session_ids(&body(json!({ "sessionIds": value })));
        assert_eq!(
            read(json!(["s-2", "s-1", "s-2"])).ok(),
            Some(vec!["s-2".to_string(), "s-1".to_string()])
        );
        for empty in [json!(null), json!([]), json!("s-1")] {
            assert_eq!(
                refusal(read(empty)).as_deref(),
                Some("sessionIds must be a non-empty array")
            );
        }
        // Repeats count towards the most one request may ask about.
        assert!(read(json!(vec!["s-1"; 200])).is_ok());
        assert_eq!(
            refusal(read(json!(vec!["s-1"; 201]))).as_deref(),
            Some("sessionIds must contain at most 200 ids")
        );
        for not_an_id in [json!(["s-1", ""]), json!(["s-1", 2])] {
            assert_eq!(
                refusal(read(not_an_id)).as_deref(),
                Some("Every sessionId must be a non-empty string")
            );
        }
        assert_eq!(
            refusal(read(json!([long]))).as_deref(),
            Some("Every sessionId must be at most 128 characters.")
        );
    }
}

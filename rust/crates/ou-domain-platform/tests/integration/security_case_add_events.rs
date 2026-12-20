//! `POST /api/security-case-evidence/add-events` as Node's `SecurityCaseEvidenceAPI.addEvents`
//! answered it before anything is kept: a person of the project, with a role that adds evidence
//! to cases and one that reads security events, the case to keep them on, at most a page of
//! events to keep, and a case the person asking cannot read answered as one that is not there.
//! What is kept is in `security_routes_pg.rs`.
use crate::common;
use crate::common::{member_headers, platform, router, send_json, TestResult};
use axum::http::{Method, StatusCode};
use ou_domain_platform::security_data::SECURITY_CASE_EVENTS_CASE_NOT_FOUND;
use serde_json::{json, Value};
use uuid::Uuid;

const ADD_EVENTS: &str = "/api/security-case-evidence/add-events";

/// The status and words of an answer, as Node's error handler answers what the route throws.
fn answer(response: &common::HttpResponse) -> TestResult<(StatusCode, String)> {
    let body: Value = response.json()?;
    Ok((
        response.status,
        body.get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    ))
}

#[tokio::test]
async fn keeping_events_on_a_case_is_refused_in_node_s_words_before_anything_is_kept() -> TestResult
{
    let (state, _store) = platform();
    let router = router(state);
    let project = Uuid::new_v4().to_string();
    let case = Uuid::new_v4().to_string();
    let events = json!([{ "eventUid": "event-1", "time": "2026-12-18T10:00:00.000Z" }]);
    let body = json!({ "securityCaseId": case, "events": events });

    // A role that adds evidence but reads no security events, and one the other way round.
    let evidence_only = member_headers("evidence-only", &project, "CreateSecurityCaseEvidence");
    let response = send_json(&router, Method::POST, ADD_EVENTS, &evidence_only, &body).await?;
    assert_eq!(
        answer(&response)?.1,
        "Keeping events on a case takes a role that can read security events."
    );
    let reader_only = member_headers("reader-only", &project, "ReadSecurityEvent");
    let response = send_json(&router, Method::POST, ADD_EVENTS, &reader_only, &body).await?;
    assert_eq!(
        answer(&response)?.1,
        "Keeping events on a case takes a role that can add evidence to cases."
    );

    // A role that may do both but reads no cases is answered as for a case that is not there.
    let no_cases = member_headers(
        "no-cases",
        &project,
        "CreateSecurityCaseEvidence,ReadSecurityEvent",
    );
    let response = send_json(&router, Method::POST, ADD_EVENTS, &no_cases, &body).await?;
    assert_eq!(
        answer(&response)?,
        (
            StatusCode::BAD_REQUEST,
            SECURITY_CASE_EVENTS_CASE_NOT_FOUND.to_string()
        )
    );

    // The case and the events to keep, in Node's words.
    let owner = member_headers("owner", &project, "ProjectOwner");
    for (payload, words) in [
        (
            json!({ "events": events }),
            "Choose the case to keep the events on.",
        ),
        (
            json!({ "securityCaseId": "case-1", "events": events }),
            "Choose the case to keep the events on.",
        ),
        (
            json!({ "securityCaseId": case }),
            "Choose the events to keep on the case.",
        ),
        (
            json!({ "securityCaseId": case, "events": [] }),
            "Choose the events to keep on the case.",
        ),
        (
            json!({ "securityCaseId": case, "events": [{ "time": "2026-12-18T10:00:00.000Z" }] }),
            "Choose the events to keep on the case.",
        ),
        (
            json!({
                "securityCaseId": case,
                "events": (0..101)
                    .map(|n| json!({ "eventUid": format!("event-{n}"), "time": "2026-12-18T10:00:00.000Z" }))
                    .collect::<Vec<_>>(),
            }),
            "Keep at most 100 events on a case at a time.",
        ),
        (body.clone(), SECURITY_CASE_EVENTS_CASE_NOT_FOUND),
    ] {
        let response = send_json(&router, Method::POST, ADD_EVENTS, &owner, &payload).await?;
        assert_eq!(
            answer(&response)?,
            (StatusCode::BAD_REQUEST, words.to_string()),
            "{payload}"
        );
    }

    // A key of the project is no person of it: Node keeps events in a person's name only.
    let response = send_json(
        &router,
        Method::POST,
        ADD_EVENTS,
        &common::api_key_headers(&project),
        &body,
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to access this project's data.".to_string()
        )
    );
    Ok(())
}

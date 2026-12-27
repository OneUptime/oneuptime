//! What the failure of a route tells the person, and what it leaves in the log (#17624).

use super::*;
use crate::dashboards_integrations::map_db_error;
use ou_runtime::testing::{answered, unexplained};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;
/// A failure, and the status and the field in which it is told.
type Told = (fn() -> PlatformError, u16, &'static str);

const WHY: &str = "error returned from database: canceling statement due to lock timeout";
const SAID: &str = "The project's Slack connection could not be read. Please try again.";
const LINE: &str = "ERROR [ref 0f1e2d3c] GET /api/asked was answered";

/// A route that answers its errors itself has them in `message`, one that throws them to Express's
/// error handler in `error`: neither tells the person anything of the database.
#[tokio::test]
async fn an_unexplained_failure_gives_a_reference_and_not_the_databases_words() -> TestResult {
    let failures: [(fn() -> PlatformError, ErrorField); 4] = [
        (|| PlatformError::Internal(WHY.into()), ErrorField::Message),
        (
            || map_db_error(DbError::Database(WHY.into())),
            ErrorField::Message,
        ),
        (
            || PlatformError::thrown(DbError::Database(WHY.into())),
            ErrorField::Error,
        ),
        (
            || PlatformError::thrown_read(AnalyticsApiError::Internal(WHY.into())),
            ErrorField::Error,
        ),
    ];
    for (failure, field) in failures {
        let failed = answered(failure).await?;
        assert_eq!((failed.status, failed.body), (500, unexplained(field)));
        assert_eq!(failed.log, [format!("{LINE} 500: {WHY}")]);
    }
    Ok(())
}

#[tokio::test]
async fn a_failure_in_words_for_the_person_keeps_them_and_gets_the_reference() -> TestResult {
    let explained: [Told; 5] = [
        (|| PlatformError::failed(SAID), 500, "message"),
        (
            || map_db_error(DbError::QueryTimeout(SAID.into())),
            504,
            "message",
        ),
        (
            || PlatformError::thrown(DbError::Failed(SAID.into())),
            500,
            "error",
        ),
        (
            || PlatformError::thrown_read(AnalyticsApiError::Timeout(SAID.into())),
            504,
            "error",
        ),
        (
            || PlatformError::ServiceUnavailable {
                message: SAID.into(),
                retry_after_secs: Some(60),
            },
            503,
            "message",
        ),
    ];
    for (failure, status, field) in explained {
        let told = answered(failure).await?;
        assert_eq!(told.status, status);
        assert_eq!(told.body, json!({ field: SAID, "reference": "0f1e2d3c" }));
        assert_eq!(told.log, [format!("{LINE} {status}: {SAID}")]);
    }
    Ok(())
}

#[tokio::test]
async fn a_refusal_is_told_as_it_was() -> TestResult {
    let refusals: [Told; 9] = [
        (|| PlatformError::BadData("Bad.".into()), 400, "message"),
        (
            || map_db_error(DbError::NotAuthenticated("Bad.".into())),
            401,
            "message",
        ),
        (
            || map_db_error(DbError::PaymentRequired("Bad.".into())),
            402,
            "message",
        ),
        (
            || map_db_error(DbError::Forbidden("Bad.".into())),
            403,
            "message",
        ),
        (
            || PlatformError::thrown(DbError::NotFound("Bad.".into())),
            404,
            "error",
        ),
        (
            || map_db_error(DbError::TenantNotFound("Bad.".into())),
            405,
            "message",
        ),
        (
            || map_db_error(DbError::SsoRequired("Bad.".into())),
            406,
            "message",
        ),
        (
            || map_db_error(DbError::Conflict("Bad.".into())),
            409,
            "message",
        ),
        (
            || map_db_error(DbError::TooManyRequests("Bad.".into())),
            429,
            "message",
        ),
    ];
    for (refusal, status, field) in refusals {
        let refused = answered(refusal).await?;
        assert_eq!(refused.status, status);
        assert_eq!(refused.body, json!({ field: "Bad." }));
        assert!(refused.log.is_empty(), "{:?}", refused.log);
    }
    Ok(())
}

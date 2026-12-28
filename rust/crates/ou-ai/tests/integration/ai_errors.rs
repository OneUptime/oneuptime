//! How the AI API answers its errors: each one's OneUptime exception, HTTP
//! status and message, as Node's exceptions answer them.

use axum::response::IntoResponse;
use ou_ai::*;
use ou_db_pg::DbError;
use ou_runtime::testing::{answered, unexplained};
use ou_wire::{ErrorField, ExceptionCode};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn answer(error: AiError) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let response = error.into_response();
    let status = response.status().as_u16();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

#[tokio::test]
async fn each_error_answers_with_its_exception_status_and_message() -> TestResult {
    let errors = [
        (
            AiError::BadData("bad".into()),
            ExceptionCode::BadDataException,
            400,
        ),
        (
            AiError::Unauthorized("sign in".into()),
            ExceptionCode::NotAuthenticatedException,
            401,
        ),
        (
            AiError::PaymentRequired("pay".into()),
            ExceptionCode::PaymentRequiredException,
            402,
        ),
        (
            AiError::Forbidden("no".into()),
            ExceptionCode::ForbiddenException,
            403,
        ),
        (
            AiError::SsoRequired("single sign-on".into()),
            ExceptionCode::SsoAuthorizationException,
            406,
        ),
        (
            AiError::NotAuthorized("not you".into()),
            ExceptionCode::NotAuthorizedException,
            422,
        ),
        (
            AiError::NotFound("gone".into()),
            ExceptionCode::NotFoundException,
            404,
        ),
        (
            AiError::Conflict("clash".into()),
            ExceptionCode::ConflictException,
            409,
        ),
        (
            AiError::TooManyRequests("slow".into()),
            ExceptionCode::TooManyRequestsException,
            429,
        ),
        (
            AiError::Failed("OpenAI did not answer".into()),
            ExceptionCode::ServerException,
            500,
        ),
        (
            AiError::ServiceUnavailable("away".into()),
            ExceptionCode::ServiceUnavailableException,
            503,
        ),
        (
            AiError::QueryTimeout("too long".into()),
            ExceptionCode::QueryTimeoutException,
            504,
        ),
    ];
    for (error, code, status) in errors {
        assert_eq!(error.exception_code(), code);
        let message = error.to_string();
        let (answered, body) = answer(error).await?;
        assert_eq!(answered, status);
        assert_eq!(body["message"], Value::String(message));
    }
    Ok(())
}

/// A refusal keeps its reason on the way to an AI route's answer: 403 is what the server does not
/// offer, 406 who has to use single sign-on first, 422 who may not.
#[tokio::test]
async fn a_refusal_keeps_its_status_in_an_ai_routes_answer() -> TestResult {
    for (refused, status) in [
        (DbError::Forbidden("switched off".into()), 403),
        (DbError::SsoRequired("single sign-on".into()), 406),
        (DbError::NotAuthorized("not you".into()), 422),
    ] {
        let why = refused.to_string();
        assert_eq!(refused.http_status(), status);
        let (answered, body) = answer(AiError::from(refused)).await?;
        assert_eq!((answered, &body["message"]), (status, &json!(why)));
    }
    Ok(())
}

#[tokio::test]
async fn an_unexplained_failure_gives_a_reference_and_not_the_databases_words() -> TestResult {
    const WHY: &str = "error returned from database: canceling statement due to lock timeout";
    const AWAY: &str = "OneUptime could not reach OpenAI.";
    let failed = answered(|| AiError::from(DbError::Database(WHY.into()))).await?;
    assert_eq!(failed.status, 500);
    assert_eq!(failed.body, unexplained(ErrorField::Message));
    let line = "ERROR [ref 0f1e2d3c] GET /api/asked was answered";
    assert_eq!(failed.log, [format!("{line} 500: {WHY}")]);

    // What is meant for the person is told, with the reference beside it.
    let explained: [(fn() -> AiError, u16); 4] = [
        (|| LlmError::Transport(AWAY.into()).into(), 500),
        (|| DbError::Failed(AWAY.into()).into(), 500),
        (|| DbError::ServiceUnavailable(AWAY.into()).into(), 503),
        (|| DbError::QueryTimeout(AWAY.into()).into(), 504),
    ];
    for (error, status) in explained {
        let told = answered(error).await?;
        assert_eq!(told.status, status);
        assert_eq!(
            told.body,
            json!({ "message": AWAY, "reference": "0f1e2d3c" })
        );
        assert_eq!(told.log, [format!("{line} {status}: {AWAY}")]);
    }

    // A refusal is told as it was.
    let refused = answered(|| AiError::TooManyRequestsRetryAfter {
        message: "slow".into(),
        retry_after_seconds: 0,
    })
    .await?;
    assert_eq!(
        (refused.status, refused.retry_after.as_deref()),
        (429, Some("1"))
    );
    assert_eq!(refused.body, json!({ "message": "slow" }));
    assert!(refused.log.is_empty(), "{:?}", refused.log);
    Ok(())
}

#[test]
fn a_governance_error_becomes_the_api_error_node_throws() {
    let mapped = |error: GovernanceError| {
        let error = AiError::from(error);
        (error.exception_code(), error.to_string())
    };
    assert_eq!(
        mapped(GovernanceError::AiDisabled),
        (
            ExceptionCode::BadDataException,
            AI_DISABLED_MESSAGE.to_string()
        )
    );
    assert_eq!(
        mapped(GovernanceError::InsufficientBalance("top up".into())),
        (
            ExceptionCode::PaymentRequiredException,
            "top up".to_string()
        )
    );
    assert_eq!(
        mapped(GovernanceError::ProjectNotFound("p1".into())),
        (ExceptionCode::NotFoundException, "p1".to_string())
    );
    assert_eq!(
        mapped(GovernanceError::RechargePaymentFailed(
            "card declined".into()
        )),
        (
            ExceptionCode::PaymentRequiredException,
            "card declined".to_string()
        )
    );
    let (code, message) = mapped(GovernanceError::DailyLimitExceeded {
        lane: AiDailyUsageLane::Incident,
        used: 10,
        limit: 5,
    });
    assert_eq!(code, ExceptionCode::TooManyRequestsException);
    assert!(message.contains("(10/5)"), "{message}");
}

#[test]
fn an_llm_error_becomes_the_api_error_node_throws() {
    let mapped = |error: LlmError| {
        let error = AiError::from(error);
        (error.exception_code(), error.to_string())
    };
    // Node throws these as BadDataException, in the provider's words.
    for (error, message) in [
        (
            LlmError::InvalidConfig("key required".into()),
            "key required",
        ),
        (LlmError::SsrfBlocked("blocked".into()), "blocked"),
        (
            LlmError::Unanswered("No response from Ollama".into()),
            "No response from Ollama",
        ),
        (
            LlmError::ProviderHttp {
                status: 401,
                message: "OpenAI API error: {}".into(),
                provider_message: String::new(),
                hint: None,
            },
            "OpenAI API error: {}",
        ),
    ] {
        assert_eq!(
            mapped(error),
            (ExceptionCode::BadDataException, message.to_string())
        );
    }
    for error in [
        LlmError::RedirectRefused(302),
        LlmError::AnswerTooLarge {
            provider: Some("OpenAI".to_string()),
            max_bytes: 10,
        },
        LlmError::Transport(
            "OpenAI API request failed: the LLM provider closed the connection before responding."
                .into(),
        ),
    ] {
        let message = error.to_string();
        assert_eq!(mapped(error), (ExceptionCode::ServerException, message));
    }
}

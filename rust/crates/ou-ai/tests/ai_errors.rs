//! How the AI API answers its errors: each one's OneUptime exception, HTTP
//! status and message, as Node's exceptions answer them.

use axum::response::IntoResponse;
use ou_ai::*;
use ou_wire::ExceptionCode;
use serde_json::Value;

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
            AiError::Internal("oops".into()),
            ExceptionCode::ServerException,
            500,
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

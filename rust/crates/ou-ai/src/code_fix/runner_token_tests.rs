use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_code_host::connections::CodeRepositoryConnectionCredentials;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_code_host::kind::CodeRepositoryType;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubTokenTransport {
    status: u16,
}

#[async_trait]
impl CodeHostTransport for StubTokenTransport {
    async fn send(
        &self,
        _request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if self.status >= 400 {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unauthorized,
                "401 unauthorized",
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            "001e# service=git-upload-pack\n0000".to_string(),
            BTreeMap::from([(
                "content-type".to_string(),
                "application/x-git-upload-pack-advertisement".to_string(),
            )]),
        ))
    }
}

#[tokio::test]
async fn runner_token_helpers_cover_gitlab_message_and_git_and_github_check_token() -> TestResult {
    let msg = gitlab_token_unavailable_message("rate limited");
    assert!(msg.contains("rate limited"));
    assert!(msg.contains("GitLab"));

    let creds = CodeRepositoryConnectionCredentials {
        username: "git".to_string(),
        token: "tok-123".to_string(),
    };

    // GitHub -> immediate Ok(())
    check_token(
        CodeRepositoryType::GitHub,
        "https://github.com",
        "https://github.com/acme/api.git",
        &creds,
        Arc::new(StubTokenTransport { status: 200 }),
    )
    .await?;

    // Plain Git -> calls GitSmartHttp::get_refs() (both Ok and 401 Err)
    check_token(
        CodeRepositoryType::Git,
        "https://git.example.test",
        "https://git.example.test/acme/api.git",
        &creds,
        Arc::new(StubTokenTransport { status: 200 }),
    )
    .await?;
    let err = check_token(
        CodeRepositoryType::Git,
        "https://git.example.test",
        "https://git.example.test/acme/api.git",
        &creds,
        Arc::new(StubTokenTransport { status: 401 }),
    )
    .await;
    assert!(err.is_err());

    Ok(())
}

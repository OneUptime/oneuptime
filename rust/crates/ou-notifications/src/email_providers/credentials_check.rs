use super::*;
use crate::aws_sign_in::takes_credentials_no_more;

// ----------------------------------------------------------------------------
// Whether each mail service still takes the server's credentials, asked without
// sending (#12949, Node's `ServerCredentialsChecks`)
// ----------------------------------------------------------------------------

/// What Amazon SES's GetAccount reads (`AMAZON_SES_ACCOUNT_PATH`).
pub const AMAZON_SES_ACCOUNT_PATH: &str = "/v2/email/account";

/// A signature AWS refused for its time rather than its key: the host's clock
/// (`AWS_CLOCK_SKEW_WORDS`).
pub(super) fn is_clock_skew(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "signature expired",
        "signature not yet current",
        "request time and the current time",
    ]
    .iter()
    .any(|words| lower.contains(words))
}

/// An answer to a check, as the explanations of a refused send read it.
pub(super) fn check_answer(answer: &CheckAnswer) -> Answer<'_> {
    Answer {
        status: answer.status,
        status_text: "",
        headers: &answer.headers,
        body: &answer.body,
    }
}

impl SendGridTransport {
    /// SendGrid: the API key's own scopes, which any key may read (`checkSendGrid`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let key = self.api_key.trim();
        run(&[key], async {
            let url = format!("{}/v3/scopes", self.base_url.trim_end_matches('/'));
            let answer = read("SendGrid", self.api.client().get(url).bearer_auth(key)).await?;
            if is_success(answer.status) {
                return Ok(CredentialsCheckOutcome::accepted());
            }
            let (said, _) = describe_sendgrid_errors(&answer.body);
            // Any key may read its own scopes: a 401 is the key refused.
            if answer.status == 401 {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "SendGrid did not accept the API key (HTTP 401){}",
                    said_or_stop(&said)
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "SendGrid answered the check with HTTP {}{}",
                answer.status,
                said_or_stop(&said)
            )))
        })
        .await
    }
}

impl PostmarkTransport {
    /// Postmark: the server the Server API Token belongs to (`checkPostmark`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let token = self.server_token.trim();
        run(&[token], async {
            let url = format!("{}/server", self.base_url.trim_end_matches('/'));
            let request = self
                .api
                .client()
                .get(url)
                .header("X-Postmark-Server-Token", token);
            let answer = read("Postmark", request).await?;
            if is_success(answer.status) {
                return Ok(CredentialsCheckOutcome::accepted());
            }
            let (code, message) = postmark_error(&check_answer(&answer));
            let status = match code {
                Some(code) => format!("HTTP {}, Postmark error {}", answer.status, js_number(code)),
                None => format!("HTTP {}", answer.status),
            };
            // 401, or ErrorCode 10: "Bad or missing API token".
            if answer.status == 401 || code == Some(10.0) {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "Postmark did not accept the Server API Token: {status}{}",
                    said_or_stop(&message)
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "Postmark answered the check with {status}{}",
                said_or_stop(&message)
            )))
        })
        .await
    }
}

impl ResendTransport {
    /// Resend: the account's domains (`checkResend`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let key = self.api_key.trim();
        run(&[key], async {
            let url = format!("{}/domains", self.base_url.trim_end_matches('/'));
            let request = self
                .api
                .client()
                .get(url)
                .bearer_auth(key)
                .header(http::header::USER_AGENT, resend_user_agent());
            let answer = read("Resend", request).await?;
            if is_success(answer.status) {
                return Ok(CredentialsCheckOutcome::accepted());
            }
            // `ResendMailProvider.readError`: its name, and its words.
            let reply = check_answer(&answer);
            let body = reply.json();
            let record = body.as_ref().filter(|body| body.is_object());
            let name = record
                .and_then(|record| record.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            let message = match words_of(record, "message") {
                Some(words) => words,
                None if !js_truthy(body.as_ref()) => answer.body.trim().to_owned(),
                None => String::new(),
            };
            let status = if name.is_empty() {
                format!("HTTP {}", answer.status)
            } else {
                format!("HTTP {} {name}", answer.status)
            };
            // A key that may only send email may not read anything else.
            if name == "restricted_api_key" {
                return Ok(CredentialsCheckOutcome::unchecked(format!(
                    "This Resend API key may only send email, so OneUptime cannot check it without sending ({status})."
                )));
            }
            if answer.status == 401
                || answer.status == 403
                || name == "invalid_api_key"
                || name == "missing_api_key"
                || message.to_lowercase().contains("api key is invalid")
            {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "Resend did not accept the API key ({status}){}",
                    said_or_stop(&message)
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "Resend answered the check with {status}{}",
                said_or_stop(&message)
            )))
        })
        .await
    }
}

impl MailgunTransport {
    /// Mailgun: the sending domain, read with the API key (`checkMailgun`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let key = self.api_key.trim();
        let domain = self.domain.trim().to_lowercase();
        run(&[key], async {
            let url = format!(
                "{}/v3/domains/{}",
                self.base_url.trim_end_matches('/'),
                encode_uri_component(&domain)
            );
            let authorization = format!("Basic {}", STANDARD.encode(format!("api:{key}")));
            let request = self
                .api
                .client()
                .get(url)
                .header(http::header::AUTHORIZATION, authorization);
            let answer = read("Mailgun", request).await?;
            // `MailgunMailProvider.readMessage`.
            let said = match read_record(Some(&Value::String(answer.body.clone()))).get("message") {
                Some(Value::String(message)) if !message.trim().is_empty() => {
                    message.trim().to_owned()
                }
                _ => answer.body.trim().to_owned(),
            };
            if is_success(answer.status) {
                let body = read_record(Some(&Value::String(answer.body.clone())));
                let state = read_words(read_record(body.get("domain")).get("state")).to_lowercase();
                return Ok(if state == "disabled" {
                    CredentialsCheckOutcome::refused(format!(
                        "Mailgun says the domain {domain} is disabled."
                    ))
                } else {
                    CredentialsCheckOutcome::accepted()
                });
            }
            if answer.status == 404 {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "Mailgun does not know the domain {domain} in this account (HTTP 404){}",
                    said_or_stop(&said)
                )));
            }
            // A domain's sending key may send and read nothing else, so a 401 cannot tell a
            // revoked key from one: the check cannot tell.
            if answer.status == 401 || answer.status == 403 {
                return Ok(CredentialsCheckOutcome::unchecked(format!(
                    "Mailgun did not let this API key read the domain {domain} (HTTP {}): a sending key may only send, so OneUptime cannot check it without sending.",
                    answer.status
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "Mailgun answered the check with HTTP {}{}",
                answer.status,
                said_or_stop(&said)
            )))
        })
        .await
    }
}

impl From<AwsSignInError> for CredentialsCheckOutcome {
    fn from(error: AwsSignInError) -> Self {
        Self::unchecked(error.message)
    }
}

impl AmazonSesTransport {
    /// Amazon SES: GetAccount, signed as the emails are (`checkAmazonSes`), which also says when
    /// SES has paused the account's sending.
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let region = self.region.trim().to_lowercase();
        let host = match amazon_ses_host(&region) {
            Ok(host) => host,
            Err(err) => {
                return CredentialsCheckOutcome::unchecked(format!(
                    "Amazon SES could not be checked: {}",
                    mail_error_words(&err)
                ))
            }
        };
        let asked = self
            .sign_in
            .ask(&region, |credentials| {
                self.ask_for_account(credentials, &region, &host)
            })
            .await;
        asked.unwrap_or_else(|not_signed_in| not_signed_in)
    }

    /// What Amazon SES says of the account that `credentials` are for.
    async fn ask_for_account(
        &self,
        credentials: AwsCredentials,
        region: &str,
        host: &str,
    ) -> Asked<Result<CredentialsCheckOutcome, CredentialsCheckOutcome>> {
        let secret_access_key = credentials.secret_access_key.trim();
        let session_token = credentials.session_token.as_deref().map(str::trim);
        let headers = sign_aws_request(&AwsSignInput {
            method: "GET",
            host,
            path: AMAZON_SES_ACCOUNT_PATH,
            query: &[],
            // The check's own `Accept` goes unsigned: a header sent twice would not sign.
            headers: &[],
            body: &[],
            access_key_id: credentials.access_key_id.trim(),
            secret_access_key,
            session_token,
            region,
            service: "ses",
            now: Utc::now(),
        });
        let signature = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .and_then(|(_, value)| value.split("Signature=").nth(1))
            .unwrap_or_default()
            .to_owned();
        let secrets = [
            secret_access_key,
            session_token.unwrap_or_default(),
            signature.as_str(),
        ];
        let mut refused_with = String::new();
        let outcome = run(&secrets, async {
            let origin = self.base_url.as_deref().map_or_else(
                || format!("https://{host}"),
                |base| base.trim_end_matches('/').to_owned(),
            );
            let mut request = self
                .api
                .client()
                .get(format!("{origin}{AMAZON_SES_ACCOUNT_PATH}"));
            for (name, value) in &headers {
                request = request.header(name.as_str(), value.as_str());
            }
            let answer = read("Amazon SES", request).await?;
            if is_success(answer.status) {
                return Ok(account_outcome(&answer.body, region));
            }
            let (code, message) = ses_error(&check_answer(&answer));
            refused_with.clone_from(&code);
            Ok(account_not_told(answer.status, &code, &message))
        })
        .await;
        Asked {
            outcome: Ok(outcome),
            refused_with,
        }
    }
}

/// Whether the account in `region` that GetAccount answered with in `body` may send.
fn account_outcome(body: &str, region: &str) -> CredentialsCheckOutcome {
    let account = read_record(Some(&Value::String(body.to_owned())));
    let enforcement = read_words(account.get("EnforcementStatus"));
    let is_paused = account.get("SendingEnabled") == Some(&Value::Bool(false))
        || enforcement.eq_ignore_ascii_case("SHUTDOWN");
    if !is_paused {
        return CredentialsCheckOutcome::accepted();
    }
    let status = if enforcement.is_empty() {
        String::new()
    } else {
        format!(" (enforcement status {enforcement})")
    };
    CredentialsCheckOutcome::refused(format!(
        "Amazon SES has paused sending for this account in {region}{status}."
    ))
}

/// What it means that GetAccount was refused with `status`, `code` and `message`.
fn account_not_told(status: u16, code: &str, message: &str) -> CredentialsCheckOutcome {
    let status = if code.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status} {code}")
    };
    // A key AWS does not know or that expired, or a secret that does not sign as the key: not a
    // signature refused for the clock.
    let is_wrong_secret = matches!(code, "SignatureDoesNotMatch" | "InvalidSignatureException")
        && !is_clock_skew(message);
    if takes_credentials_no_more(code) || is_wrong_secret {
        return CredentialsCheckOutcome::refused(format!(
            "Amazon SES did not accept the credentials ({status}){}",
            said_or_stop(message)
        ));
    }
    // An IAM identity allowed ses:SendEmail alone may not read the account.
    if code.starts_with("AccessDenied") {
        return CredentialsCheckOutcome::unchecked(format!(
            "This IAM identity may not read the Amazon SES account ({status}), so OneUptime cannot check it without sending."
        ));
    }
    CredentialsCheckOutcome::unchecked(format!(
        "Amazon SES answered the check with {status}{}",
        said_or_stop(message)
    ))
}

impl MicrosoftGraphTransport {
    /// Microsoft Graph: a token, as the emails are sent with (`checkMicrosoftGraph`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let Some(oauth) = self.oauth.as_ref() else {
            return CredentialsCheckOutcome::unchecked(
                "The Microsoft Graph settings are not all set, so they could not be checked.",
            );
        };
        // The client secret, or the private key a JWT Bearer grant signs with in its place.
        let secret = match &oauth.config.grant {
            SmtpOAuthGrant::ClientCredentials { client_secret } => client_secret.trim(),
            SmtpOAuthGrant::JwtBearer {
                private_key_pem, ..
            } => private_key_pem.trim(),
        };
        if [
            oauth.config.client_id.as_str(),
            secret,
            oauth.config.token_url.as_str(),
            oauth.config.scope.as_str(),
        ]
        .iter()
        .any(|setting| setting.trim().is_empty())
        {
            return CredentialsCheckOutcome::unchecked(
                "The Microsoft Graph settings are not all set, so they could not be checked.",
            );
        }
        run(&[secret], async {
            Ok(match oauth.service.get_access_token(&oauth.config).await {
                Ok(_) => CredentialsCheckOutcome::accepted(),
                Err(err) => {
                    let words = mail_error_words(&err);
                    let message = if words.is_empty() {
                        "the OAuth provider gave no access token.".to_owned()
                    } else {
                        words
                    };
                    read_oauth_refusal(&message).unwrap_or_else(|| {
                        CredentialsCheckOutcome::unchecked(format!(
                            "Microsoft Graph could not be checked: {message}"
                        ))
                    })
                }
            })
        })
        .await
    }
}

/// A mail error's own words, on one line, without the kind of error before them.
pub(crate) fn mail_error_words(err: &EmailError) -> String {
    let words = match err {
        EmailError::Provider { message, .. } | EmailError::Smtp { message, .. } => message.clone(),
        EmailError::OAuth(words)
        | EmailError::SignInNotAnswered(words)
        | EmailError::Transport(words)
        | EmailError::Unanswered(words)
        | EmailError::Validation(words)
        | EmailError::Template(words) => words.clone(),
    };
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

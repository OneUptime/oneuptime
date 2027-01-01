//! The page a project's single sign-on confirmation link opens and ends on (Node's
//! `API/ProjectSsoSignInConfirmation.ts`), and the account's second step on it.
//!
//! The link proves the mailbox, which is the first step of a sign-in. What it confirms signs the
//! account in from then on with nothing else asked, so an account with two-factor authentication
//! passes it here: with a code, or with a session of the browser's that passed it.
//!
//! A sign-in that lacks nothing but this step is answered with the same page, and goes on from it
//! as it was started ([`LinkKind::SecondStep`]).

use super::*;
use crate::authenticator_codes::USED_CODE_MESSAGE;
use crate::project_sso_confirmation::{
    check_link, check_new_account_link, confirm_account_page, confirm_new_account,
    confirm_new_account_page, outcome_page, project_name, sign_in_start_route, spend_link,
    CheckedLink, LinkAddress, LinkKind, ProjectSsoConfirmationOutcome, SecondStepAsk, SignedLink,
    PROJECT_SSO_NEW_ACCOUNT_PARAMETER,
};
use crate::request_origin::read_session_sign_in;
use crate::sso_consent::SAML;

/// What the page says to a form sent without a code.
const CODE_NEEDED_MESSAGE: &str =
    "Enter a code from your authenticator app, or a backup code, to confirm.";

/// What a provider's sign-in can be started with, which its page hands on to the next one: what the
/// mobile app asks with, and that the person is to sign in afresh.
const STARTED_WITH: [&str; 5] = [
    "mobile",
    "state",
    "codeChallenge",
    "codeChallengeMethod",
    REAUTHENTICATE_QUERY_PARAM,
];

/// An account's link, as its page is opened with it or posts it back.
struct OpenedLink<'a> {
    signed: SignedLink<'a>,
    address: LinkAddress<'a>,
    /// Of [`STARTED_WITH`], what the sign-in that it answers was started with.
    started_with: Vec<(&'static str, &'a str)>,
}

impl<'a> OpenedLink<'a> {
    fn read(address: LinkAddress<'a>, field: impl Fn(&str) -> &'a str) -> Self {
        let token = |kind: LinkKind| (kind, field(kind.token_parameter()));
        let (kind, token) = match token(LinkKind::SecondStep) {
            (_, "") => token(LinkKind::Mailbox),
            asked => asked,
        };
        let handed_on = STARTED_WITH.map(|name| (name, field(name)));
        let is_sign_in = kind == LinkKind::SecondStep;
        Self {
            signed: (kind, token, field("signature")),
            address,
            started_with: handed_on
                .into_iter()
                .filter(|(_, value)| is_sign_in && !value.is_empty())
                .collect(),
        }
    }

    /// Where the sign-in starts again.
    fn start(&self) -> String {
        let route = sign_in_start_route(self.address);
        if self.started_with.is_empty() {
            return route;
        }
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.extend_pairs(&self.started_with);
        format!("{route}?{}", query.finish())
    }

    /// The page that asks `link`'s account to confirm.
    async fn page(
        &self,
        state: &IdentityAppState,
        link: &CheckedLink,
        second_step: SecondStepAsk<'_>,
    ) -> Result<Response, AuthError> {
        let (kind, token, signature) = self.signed;
        let mut fields = json!({ kind.token_parameter(): token, "signature": signature });
        for (name, value) in &self.started_with {
            fields[name] = (*value).into();
        }
        let name = project_name(state, self.address.1).await?;
        let page = confirm_account_page(self.address, &name, link, fields, second_step);
        Ok(confirmation_page::response(&page))
    }

    /// Where the link ends. A sign-in goes straight on, and one of the mobile app's ends nowhere
    /// but in the app: its browser shows no way back.
    fn ends(&self, outcome: ProjectSsoConfirmationOutcome) -> Result<Response, AuthError> {
        let (kind, ..) = self.signed;
        if (kind, &outcome)
            == (
                LinkKind::SecondStep,
                &ProjectSsoConfirmationOutcome::Confirmed,
            )
        {
            return found(&self.start());
        }
        let page = outcome_page(outcome, kind, &self.start());
        if self.started_with.contains(&("mobile", "true")) {
            let said = page["message"].as_str().unwrap_or_default();
            let error = PROJECT_SSO_CONFIRMATION_REQUIRED_ERROR;
            return Ok(sso_message_response("", said, error, true));
        }
        Ok(confirmation_page::response(&page))
    }
}

/// `GET /sso-sign-in-confirmation/{kind}/{projectId}/{providerId}`: the page
/// a confirmation link opens, asking to confirm, or saying why it cannot.
/// It spends nothing: a mail scanner opens links before their person does.
pub(super) async fn handle_project_sso_confirmation_get(
    State(state): State<Arc<IdentityAppState>>,
    Path((kind, PathId(project_id), PathId(provider_id))): Path<(String, PathId, PathId)>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let read = |key: &str| query.get(key).map(String::as_str).unwrap_or_default();
    let address = (kind.as_str(), project_id.as_str(), provider_id.as_str());
    let opened = OpenedLink::read(address, read);
    let account = read(PROJECT_SSO_NEW_ACCOUNT_PARAMETER);
    if !account.is_empty() {
        return match check_new_account_link(&state, account, address).await? {
            Ok((_, provider)) => {
                let name = project_name(&state, &project_id).await?;
                let page = confirm_new_account_page(address, &name, &provider, account);
                Ok(confirmation_page::response(&page))
            }
            Err(refused) => opened.ends(refused),
        };
    }
    let link = match check_link(&state, opened.signed, address).await? {
        Ok(link) => link,
        Err(refused) => return opened.ends(refused),
    };
    let asks = has_second_step(&state, &link.user).await?
        && !is_signed_in_past_second_step(&state, &headers, &link.user).await;
    let second_step = match asks {
        true => SecondStepAsk::Code { refusal: None },
        false => SecondStepAsk::Not,
    };
    opened.page(&state, &link, second_step).await
}

/// `POST /sso-sign-in-confirmation/{kind}/{projectId}/{providerId}`: confirms
/// the link the page carries - an account's signed token, spent here, or a
/// new account's claim - and answers where it ends. A second step that
/// is not passed leaves the link as it is, and answers the page again.
pub(super) async fn handle_project_sso_confirmation_post(
    State(state): State<Arc<IdentityAppState>>,
    Path((kind, PathId(project_id), PathId(provider_id))): Path<(String, PathId, PathId)>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let body = posted_fields(&headers, &body)?;
    let address = (kind.as_str(), project_id.as_str(), provider_id.as_str());
    let opened = OpenedLink::read(address, |field| text_of(&body, field));
    let account = text_of(&body, PROJECT_SSO_NEW_ACCOUNT_PARAMETER);
    if !account.is_empty() {
        return opened.ends(confirm_new_account(&state, account, address).await?);
    }
    let link = match check_link(&state, opened.signed, address).await? {
        Ok(link) => link,
        Err(refused) => return opened.ends(refused),
    };
    let is_asked = has_second_step(&state, &link.user).await?;
    if is_asked {
        let code = text_of(&body, "code");
        let passed = pass_second_step(&state, &headers, &link, address, code, &meta.origin);
        if let Err(refusal) = passed.await? {
            let second_step = SecondStepAsk::Code {
                refusal: Some(&refusal),
            };
            return opened.page(&state, &link, second_step).await;
        }
    } else if opened.signed.0 == LinkKind::SecondStep {
        // Turned off or reset meanwhile: what they agreed to does as it is.
        return found(&opened.start());
    }
    opened.ends(spend_link(&state, link, is_asked).await?)
}

/// Whether the browser is signed in to `user`'s account, and passed its second step to be: with a
/// code, a security key or a passkey. A session that single sign-on opened has not.
async fn is_signed_in_past_second_step(
    state: &IdentityAppState,
    headers: &HeaderMap,
    user: &UserRecord,
) -> bool {
    let Ok((account, session)) = authenticate_session(state, headers).await else {
        return false;
    };
    let sign_in = read_session_sign_in(session.additional_info.as_ref());
    account.id == user.id
        && sign_in
            .is_some_and(|by| by.second_factor.is_some() || by.method == SignInMethod::Passkey)
}

/// Passes the second step of the link's account with `code`, or with the browser's own session
/// when it is OneUptime's page that asks. `Err` is what the page says of a code that is refused.
async fn pass_second_step(
    state: &IdentityAppState,
    headers: &HeaderMap,
    link: &CheckedLink,
    (kind, project_id, _): LinkAddress<'_>,
    code: &str,
    origin: &RequestOrigin,
) -> Result<Result<(), String>, AuthError> {
    let user = &link.user;
    let sent_by = headers.get("sec-fetch-site");
    let is_own_page = sent_by.is_some_and(|site| site.as_bytes() == b"same-origin");
    if is_own_page && is_signed_in_past_second_step(state, headers, user).await {
        return Ok(Ok(()));
    }
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.is_empty() {
        return Ok(Err(CODE_NEEDED_MESSAGE.to_string()));
    }
    let is_of_app = code.len() == 6 && code.bytes().all(|digit| digit.is_ascii_digit());
    let kind_of_code = match is_of_app {
        true => TwoFactorCodeKind::AuthenticatorCode,
        false => TwoFactorCodeKind::BackupCode,
    };
    let refused = |reason: SignInFailureReason| {
        let method = match kind {
            SAML => SignInMethod::Saml,
            _ => SignInMethod::OpenIdConnect,
        };
        let project = Uuid::parse_str(project_id).ok();
        let sign_in = AttemptedSignIn::through(method, Some(&link.provider.name), project);
        state.record_failed_sign_in(&user.id, reason, sign_in, origin);
    };
    let now = Utc::now().timestamp_millis();
    let counted = state.wrong_codes.start_check(kind_of_code, &user.id, now);
    let in_a_row = match counted.await {
        CodeCheck::Allowed {
            wrong_codes_in_a_row,
        } => wrong_codes_in_a_row,
        CodeCheck::Waiting { wait_seconds } => {
            refused(SignInFailureReason::TooManyWrongCodes);
            return Ok(Err(kind_of_code.waiting_message(wait_seconds)));
        }
        CodeCheck::Unavailable => {
            let (_, unavailable) = IdentityRateLimitBucket::TwoFactor.refusal_messages();
            return Ok(Err(unavailable.to_string()));
        }
    };
    let refusal = match is_of_app {
        true => refusal_of_app_code(state, user, &code).await?,
        false => refusal_of_backup_code(state, user, &code, origin).await?,
    };
    let Some((reason, refusal)) = refusal else {
        state.wrong_codes.forget(&user.id).await;
        return Ok(Ok(()));
    };
    refused(reason);
    // Read first: whoever asks whether to tell the owner takes it on to tell them.
    let begun_with = how_it_began(state, link, project_id).await?;
    if state
        .wrong_codes
        .should_tell_owner(&user.id, in_a_row)
        .await
    {
        let event = AccountSecurityEvent::WrongTwoFactorCodes {
            in_a_row,
            begun_with,
        };
        tell_owner(state, user, event, origin);
    }
    Ok(Err(refusal.to_string()))
}

/// How whoever enters codes for `link` came to be asked for them: from its account's mailbox, or
/// signed in as its person through the provider itself.
async fn how_it_began(
    state: &IdentityAppState,
    link: &CheckedLink,
    project_id: &str,
) -> Result<SignInBegunWith, AuthError> {
    Ok(match link.kind {
        LinkKind::Mailbox => SignInBegunWith::EmailedLink,
        LinkKind::SecondStep => SignInBegunWith::ProjectSso {
            provider: link.provider.in_words(),
            project_name: project_name(state, project_id).await?,
            is_managed: state.store.is_user_managed_by_sso(&link.user).await?,
        },
    })
}

/// Uses `code` up as one that any of `user`'s authenticator apps shows now, or says why it is
/// none.
async fn refusal_of_app_code(
    state: &IdentityAppState,
    user: &UserRecord,
    code: &str,
) -> Result<Option<(SignInFailureReason, &'static str)>, AuthError> {
    let mut refusal = TWO_FACTOR_WRONG_CODE_MESSAGE;
    let apps = state.store.list_totp_authenticators(&user.id).await?;
    for app in apps.iter().filter(|app| app.is_verified) {
        match take_authenticator_code(state, app, code).await {
            Ok(()) => return Ok(None),
            Err(AuthError::BadData(said)) if said == USED_CODE_MESSAGE => {
                refusal = USED_CODE_MESSAGE;
            }
            Err(AuthError::BadData(_)) => {}
            Err(unavailable) => return Err(unavailable),
        }
    }
    Ok(Some((SignInFailureReason::WrongAuthenticatorCode, refusal)))
}

/// Spends `code` as one of `user`'s backup codes, which its owner is told of, or says why it is
/// none.
async fn refusal_of_backup_code(
    state: &IdentityAppState,
    user: &UserRecord,
    code: &str,
    origin: &RequestOrigin,
) -> Result<Option<(SignInFailureReason, &'static str)>, AuthError> {
    let hash = hash_backup_code(code, &user.id, &state.config.encryption_secret);
    let used = |left: &usize| {
        let event = AccountSecurityEvent::BackupCodeUsed {
            remaining: *left,
            used_for: BackupCodeUse::SignIn,
        };
        security_mail(&user.email, user, event, origin)
    };
    let told = |left: &usize| state.mailer.job_of(&used(left));
    let spent = state.store.spend_backup_code(&user.id, &hash, &told);
    let Some(spent) = spent.await? else {
        let refusal = TWO_FACTOR_WRONG_BACKUP_CODE_MESSAGE;
        return Ok(Some((SignInFailureReason::WrongBackupCode, refusal)));
    };
    if let Some(left) = spent.left {
        send_unless_queued(state, used(&left));
    }
    Ok(None)
}

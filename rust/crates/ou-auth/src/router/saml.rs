//! SAML signing certificate, Project SSO confirmation, and all 5 SAML scopes (including Project/Global SLO).

use super::*;

// ============================================================================
// 4. SAML Signing Cert, Project SSO Confirmation & All 5 SAML Scopes
// ============================================================================

pub(super) async fn handle_saml_signing_certificate(
    State(state): State<Arc<IdentityAppState>>,
) -> Result<Response, AuthError> {
    let key = state.saml_signing_key().await?.ok_or_else(|| {
        AuthError::NotFound("SAML signing certificate is not configured.".to_string())
    })?;
    Ok((
        StatusCode::OK,
        [
            (http::header::CONTENT_TYPE, "application/x-pem-file"),
            (
                http::header::CONTENT_DISPOSITION,
                "attachment; filename=\"oneuptime-saml-signing.crt\"",
            ),
        ],
        key.certificate_pem.clone(),
    )
        .into_response())
}

/// A text parameter as Node's `readString` reads it: `""` unless it is text.
pub(super) fn text_of<'a>(source: &'a Value, key: &str) -> &'a str {
    source.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// `GET /sso-sign-in-confirmation/{kind}/{projectId}/{providerId}`: the page
/// a confirmation link opens, asking to confirm, or saying why it cannot
/// (Node's `API/ProjectSsoSignInConfirmation.ts`). It spends nothing.
pub(super) async fn handle_project_sso_confirmation_get(
    State(state): State<Arc<IdentityAppState>>,
    Path((kind, PathId(project_id), PathId(provider_id))): Path<(String, PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let read = |key: &str| query.get(key).map(String::as_str).unwrap_or_default();
    let key = &state.config.token_signing_key;
    let account = read(PROJECT_SSO_NEW_ACCOUNT_PARAMETER);
    let route = (kind.as_str(), project_id.as_str(), provider_id.as_str());
    let page = if !account.is_empty() {
        match read_new_account_token(key, account, &kind, &project_id, &provider_id) {
            None => invalid_link_page(),
            Some(claims) if claims.is_expired => expired_link_page(),
            Some(_) => {
                let name = project_name(&state, &project_id).await?;
                confirm_new_account_page(route, &name, account)
            }
        }
    } else {
        let (token, signature) = (read("token"), read("signature"));
        let is_signed_link = is_project_sso_kind(&kind)
            && is_hyphenated_uuid(&project_id)
            && is_hyphenated_uuid(&provider_id)
            && is_hyphenated_uuid(token)
            && is_confirmation_signature_valid(
                key,
                token,
                signature,
                &kind,
                &project_id,
                &provider_id,
            );
        match is_signed_link {
            true => {
                let name = project_name(&state, &project_id).await?;
                confirm_account_page(route, &name, token, signature)
            }
            false => invalid_link_page(),
        }
    };
    Ok(confirmation_page::response(&page))
}

/// `POST /sso-sign-in-confirmation/{kind}/{projectId}/{providerId}`: confirms
/// the link the page carries - an account's signed token, spent here, or a
/// new account's claim - and answers the page it ends on.
pub(super) async fn handle_project_sso_confirmation_post(
    State(state): State<Arc<IdentityAppState>>,
    Path((kind, PathId(project_id), PathId(provider_id))): Path<(String, PathId, PathId)>,
    headers: HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let body = posted_fields(&headers, &body)?;
    let account = text_of(&body, PROJECT_SSO_NEW_ACCOUNT_PARAMETER);
    let outcome = if !account.is_empty() {
        let confirm = crate::project_sso_confirmation::confirm_new_account;
        confirm(&state, account, &kind, &project_id, &provider_id).await?
    } else {
        let (token, signature) = (text_of(&body, "token"), text_of(&body, "signature"));
        let confirm = crate::project_sso_confirmation::confirm;
        confirm(&state, token, signature, &kind, &project_id, &provider_id).await?
    };
    let page = outcome_page(outcome, &kind, &project_id, &provider_id);
    Ok(confirmation_page::response(&page))
}

#[derive(Debug, Deserialize)]
pub(super) struct SamlSloForm {
    #[serde(rename = "SAMLRequest", default)]
    saml_request: Option<String>,
    #[serde(rename = "SAMLResponse", default)]
    saml_response: Option<String>,
    #[serde(rename = "RelayState", default)]
    relay_state: Option<String>,
}

/// What a sign-in start answers for a provider that is not there, or is
/// off: `not_found`; or, for a Sign In Again through a provider since gone,
/// the sign-in page (`SignInAgain.sendToSignInPage`).
pub(super) fn gone_provider(
    state: &IdentityAppState,
    query: &HashMap<String, String>,
    not_found: &str,
) -> Result<Response, AuthError> {
    if is_sign_in_again_requested(query) {
        return found(&format!("{}/accounts/login", state.config.server_address()));
    }
    Err(AuthError::BadData(not_found.to_string()))
}

/// What a SAML provider needs before anyone is sent to it: its Sign On URL
/// and, but for a status page's, its Issuer (`SSO.ts`, `GlobalSSO.ts`,
/// `StatusPageSSO.ts`).
pub(super) fn assert_saml_provider_startable(
    provider: &SamlProviderConfig,
    needs_issuer: bool,
) -> Result<(), AuthError> {
    if provider.sign_on_url.is_empty() {
        return Err(AuthError::BadData("Sign On URL not found".to_string()));
    }
    if needs_issuer && provider.issuer_url.is_empty() {
        return Err(AuthError::BadData("Issuer not found".to_string()));
    }
    Ok(())
}

/// What an OIDC provider needs before anyone is sent to it: where its
/// discovery document is, and its client's ID and secret (`OIDC.ts`,
/// `GlobalOIDC.ts`, `StatusPageOIDC.ts`, `DashboardOIDC.ts`, `FormOIDC.ts`).
pub(super) fn assert_oidc_provider_startable(
    scope: OidcScope,
    provider: &OidcProviderConfig,
) -> Result<(), AuthError> {
    let missing = if provider.discovery_url.is_empty() {
        scope.no_discovery_url_message()
    } else if provider.client_id.is_empty() || provider.client_secret.is_empty() {
        scope.no_client_message()
    } else {
        return Ok(());
    };
    Err(AuthError::BadData(missing.to_string()))
}

/// Why nobody can sign in through the SAML provider of a dashboard or a form.
#[derive(Debug, Clone, Copy)]
enum PrivateSamlProblem {
    /// The address of the sign-in names no provider.
    NoneNamed,
    /// The provider is not there, or is off.
    GoneOrOff,
    NoIssuerUrl,
    NoSignOnUrl,
    NoCertificate,
    /// The identity provider sent nothing.
    NoResponse,
}

impl PrivateSamlProblem {
    /// What the visitor of `kind` reads: what is wrong, and whom to ask (`DashboardSSO.ts`,
    /// `FormSSO.ts`). A status page says it in a project's words (`StatusPageSSO.ts`).
    fn refusal(self, kind: PrivateResourceKind) -> AuthError {
        let page = match kind {
            PrivateResourceKind::StatusPage => "status page",
            PrivateResourceKind::Dashboard => "dashboard",
            PrivateResourceKind::Form => "form",
        };
        let lacks = |part: &str| {
            format!("This single sign-on provider has no {part}. Ask the {page}'s team to add it on the {page}'s Single Sign-On page.")
        };
        AuthError::BadData(match self {
            Self::NoneNamed => format!("This sign-in link names no single sign-on provider. Open the {page}'s link and sign in from there."),
            Self::GoneOrOff => format!("This single sign-on provider is not set up for this {page}, or is turned off. Ask the {page}'s team to check its Single Sign-On settings."),
            Self::NoIssuerUrl => lacks("Issuer URL"),
            Self::NoSignOnUrl => lacks("Sign On URL"),
            Self::NoCertificate => lacks("public certificate"),
            Self::NoResponse => format!("The identity provider sent no SAML response. Open the {page}'s link and sign in again."),
        })
    }
}

/// The SAML provider `provider_id` of the dashboard or form `resource_id`, which is on, or what its
/// visitor reads.
async fn private_saml_provider(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    provider_id: &str,
) -> Result<SamlProviderConfig, AuthError> {
    if !is_object_id(provider_id) {
        return Err(PrivateSamlProblem::NoneNamed.refusal(kind));
    }
    let provider = state.store.find_saml_provider(provider_id).await?;
    provider
        .filter(|p| p.owner_id.as_deref() == Some(resource_id) && p.is_enabled)
        .ok_or_else(|| PrivateSamlProblem::GoneOrOff.refusal(kind))
}

pub(super) async fn start_saml_redirect(
    state: &IdentityAppState,
    provider: &SamlProviderConfig,
    sp: &SamlServiceProvider,
    query: &HashMap<String, String>,
    cookie_protocol: HttpProtocol,
) -> Result<Response, AuthError> {
    let is_mobile = query.get("mobile").map(String::as_str) == Some("true");
    let force_authn = is_sign_in_again_requested(query) && !is_mobile;
    let mut cookies = Vec::new();
    let mut relay_state = query.get("RelayState").cloned().filter(|rs| {
        let trimmed = rs.trim();
        !trimmed.eq_ignore_ascii_case("mobile")
            && !trimmed.to_ascii_lowercase().starts_with("mobile:")
    });

    if is_mobile {
        let flow_id = match start_provider_mobile_flow(state, query, true).await {
            Ok(id) => id,
            Err(resp) => return Ok(resp),
        };
        cookies.push(MobileSsoHandOff::build_intent_cookie(
            &provider.id,
            flow_id.as_deref(),
            cookie_protocol,
        ));
        relay_state = Some(match flow_id {
            Some(id) => format!("mobile:{id}"),
            None => "mobile".to_string(),
        });
    }

    let request_id = force_authn.then(|| {
        create_saml_sign_in_again_request_id(
            &state.config.token_signing_key,
            &provider.id,
            Utc::now(),
        )
    });
    let url = create_saml_request_url(
        &provider.sign_on_url,
        &sp.reply_url,
        &sp.entity_id,
        force_authn,
        request_id.as_deref(),
        relay_state.as_deref(),
        None,
    )?;
    redirect_with_cookies(&url, &cookies)
}

/// Node's discovery by email (`GET /service-provider-login?email=`): the
/// enabled SAML providers of each project that proved it owns the address's
/// domain and named it for them (`ProjectSsoDiscovery.findSamlProviders`).
pub(super) async fn handle_project_saml_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    discover_project_providers(&state, &query, DiscoveredProtocol::Saml).await
}

/// What a discovery by email answers. No address is refused in `message`,
/// as Node sends it; one that is not an address is thrown by Node's
/// `Email`, so it is in `error`. Each provider is listed with the columns
/// Node selects, as its entity list writes them.
pub(super) async fn discover_project_providers(
    state: &IdentityAppState,
    query: &HashMap<String, String>,
    protocol: DiscoveredProtocol,
) -> Result<Response, AuthError> {
    let Some(email) = query.get("email").filter(|email| !email.is_empty()) else {
        return Err(AuthError::BadData("Email is required".to_string()));
    };
    let address = js::trim(email).to_lowercase();
    if !is_valid_email(&address) {
        let refusal = format!("Email {} is not in valid format.", refused_value(&address));
        return Ok(AuthError::BadData(refusal).into_thrown_response());
    }
    let found = match email_domain(&address) {
        Some(domain) => {
            state
                .store
                .discover_project_providers(protocol, domain)
                .await?
        }
        None => Vec::new(),
    };
    let data = found
        .into_iter()
        .map(|provider| {
            json!({
                "_id": provider.id,
                "project": { "name": provider.project_name },
                "projectId": { "_type": "ObjectID", "value": provider.project_id },
                "name": provider.name,
                "description": provider.description,
            })
        })
        .collect();
    Ok(entity_list_answer(query, data))
}

/// The domain a discovery looks an address up by (`getEmailDomain`): what
/// follows its last `@`, when that reads as a domain name.
pub(super) fn email_domain(address: &str) -> Option<&str> {
    let (_, domain) = address.rsplit_once('@')?;
    is_valid_domain(domain).then_some(domain)
}

/// Whether `domain` reads as a domain name (`Domain.isValidDomain`): at
/// most 253 characters, labels of letters, digits and inner hyphens, and a
/// last label of 2 to 63 letters.
pub(super) fn is_valid_domain(domain: &str) -> bool {
    let Some((labels, top)) = domain.rsplit_once('.') else {
        return false;
    };
    domain.len() <= 253
        && (2..=63).contains(&top.len())
        && top.bytes().all(|b| b.is_ascii_alphabetic())
        && labels.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// As much of a refused value as a refusal repeats
/// (`MAX_REFUSED_VALUE_LENGTH`).
pub(super) const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// A refused value as Node's refusals repeat it (`refusedValue`): its first
/// [`MAX_REFUSED_VALUE_LENGTH`] UTF-16 units and `…`, one fewer rather than
/// half a character.
pub(super) fn refused_value(text: &str) -> String {
    if js::utf16_len(text) <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let kept: String = text
        .chars()
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    format!("{kept}…")
}

/// Node's list envelope (`sendJsonArrayResponse`): `count` is how many were
/// found, and `skip` and `limit` say back the query's, read as `parseInt`
/// reads them; `limit` is 10 when none is asked.
pub(super) fn entity_list_answer(query: &HashMap<String, String>, data: Vec<Value>) -> Response {
    let count = data.len();
    let window = |name: &str, unasked: u32| match query.get(name).filter(|t| !t.is_empty()) {
        Some(text) => parse_int(text).map_or(Value::Null, js_number),
        None => json!(unasked),
    };
    let (skip, limit) = (window("skip", 0), window("limit", DEFAULT_LIMIT));
    let negative = |n: &Value| n.as_f64().is_some_and(|n| n < 0.0);
    if negative(&skip) || negative(&limit) {
        // `new PositiveNumber(...)` throws, and the route hands it on.
        let refusal = "positiveNumber cannot be less than 0".to_string();
        return AuthError::BadData(refusal).into_thrown_response();
    }
    Json(json!({ "data": data, "count": count, "skip": skip, "limit": limit })).into_response()
}

/// JavaScript's `parseInt(text)`: white space, a sign, `0x` for
/// hexadecimal, then as many digits as there are, the number they name
/// rounded once to the nearest double; none is `NaN` (`None`).
pub(super) fn parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(js::is_whitespace);
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, text) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(rest) => (16, rest),
        None => (10, text),
    };
    let digits = text
        .split(|ch: char| !ch.is_digit(radix))
        .next()
        .unwrap_or_default();
    let value = match radix {
        16 => hexadecimal(digits)?,
        _ => digits.parse::<f64>().ok()?,
    };
    Some(sign * value)
}

/// The number hexadecimal `digits` name, rounded once to the nearest
/// double; none for no digits. Past its first 125 bits or so, a number is
/// kept as how many bits follow, and whether any is set: a bit that far
/// below where the double is rounded stands for them all.
pub(super) fn hexadecimal(digits: &str) -> Option<f64> {
    let (mut kept, mut dropped_bits, mut is_inexact) = (None::<u128>, 0, false);
    for digit in digits.chars().filter_map(|ch| ch.to_digit(16)) {
        match kept.unwrap_or(0) {
            leading if leading >> 124 == 0 => kept = Some(leading << 4 | u128::from(digit)),
            _ => (dropped_bits, is_inexact) = (dropped_bits + 4, is_inexact || digit != 0),
        }
    }
    kept.map(|kept| (kept | u128::from(is_inexact)) as f64 * 2f64.powi(dropped_bits))
}

/// A number as `JSON.stringify` writes it: in the fewest digits that read
/// back as it, a whole one without a point, `-0` as `0`, and one that is
/// no finite number as `null`. Rust writes a double's digits as JavaScript
/// does, and a JSON number is read from them as from Node's.
pub(super) fn js_number(value: f64) -> Value {
    let digits = format!("{}", value + 0.0);
    digits
        .parse::<serde_json::Number>()
        .map_or(Value::Null, Value::Number)
}

pub(super) async fn handle_project_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(project_id), PathId(provider_id))): Path<(PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(project_id.as_str()) && p.is_enabled);
    let Some(provider) = provider else {
        return gone_provider(&state, &query, "SSO Config not found");
    };
    assert_saml_provider_startable(&provider, true)?;
    let sp = SamlServiceProvider::for_project_sso(
        state.config.protocol,
        &state.config.host,
        &project_id,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

/// `GET` or `POST /idp-login/{projectId}/{projectSsoId}`: where a project's
/// SAML provider sends the person back (`SSO.ts` `loginUserWithSso`), its
/// response read from the body as Express's parsers leave it.
pub(super) async fn handle_project_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    Path((PathId(project_id), PathId(provider_id))): Path<(PathId, PathId)>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let fields = posted_fields(&headers, &body)?;
    let saml_response = posted_saml_response(&fields)?;
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(project_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData("SSO Config not found".to_string()))?;
    assert_saml_provider_verifiable(&provider)?;
    let sp = SamlServiceProvider::for_project_sso(
        state.config.protocol,
        &state.config.host,
        &project_id,
        &provider_id,
    );
    let now = Utc::now();
    let verified = verify_posted_response(&provider, &sp, saml_response, now).await?;
    assert_saml_issuer(&provider.issuer_url, &verified, SAML_ISSUER_MISMATCH, true)?;
    let resolved_provider_id = provider.id.as_str();
    let resolved_project_id = provider.owner_id.as_deref().unwrap_or(&project_id);
    SamlAssertionOneTimeUse::claim(
        state.challenges.as_ref(),
        SamlProviderKind::ProjectSso,
        resolved_provider_id,
        &verified,
        now,
    )
    .await?;

    let saml_sign_in = saml_sign_in_for_sign_out(&provider, "ProjectSSO", &verified);
    let requested_at = verified.in_response_to.as_deref().and_then(|id| {
        read_saml_sign_in_again_request_id(
            &state.config.token_signing_key,
            resolved_provider_id,
            id,
            now,
        )
    });
    let sign_in_again = sign_in_again_outcome(
        ("project SSO", resolved_provider_id),
        requested_at,
        verified.authn_instant,
        now,
    );
    let relay_state = fields.get("RelayState").and_then(Value::as_str);
    let is_mobile = is_mobile_sso_callback(resolved_provider_id, &headers, relay_state, None);
    let answer = complete_project_sso_login(
        &state,
        ProjectSsoCompletion {
            project_id: resolved_project_id,
            provider_id: resolved_provider_id,
            provider_name: &provider.name,
            kind: "saml",
            provider_type: "ProjectSSO",
            default_team_ids: &provider.default_team_ids,
            email: &verified.email,
            name: verified.name.as_deref(),
            object_id: verified.object_id.as_deref(),
            headers: &headers,
            meta: &meta,
            relay_state,
            oidc_mobile_flow: None,
            provider_sign_in: saml_sign_in.map(ProviderSignIn::Saml),
            sign_in_again,
        },
    )
    .await;
    Ok(forgetting_the_app(
        is_mobile,
        answer,
        resolved_provider_id,
        &meta,
    ))
}

/// `answer`, taking the mobile app's intent away with it when the sign-in was one the app
/// started, whatever it was answered.
fn forgetting_the_app(
    is_mobile: bool,
    answer: Result<Response, AuthError>,
    provider_id: &str,
    meta: &RequestMeta,
) -> Response {
    let removal = is_mobile.then(|| mobile_intent_removal(provider_id, meta.cookie_protocol));
    forgetting(answer, removal.as_slice())
}

/// The enabled global SAML providers a sign-in page offers
/// (`GET /global-sso/service-provider-login`).
pub(super) async fn handle_global_saml_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let providers = state.store.list_global_saml_providers().await?;
    let listed = providers
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str(), p.description.as_str()));
    Ok(global_provider_list(&query, listed))
}

/// Global providers as Node lists them: `_id`, name and description, by
/// ID (its default order), at most `LIMIT_PER_PROJECT` of them.
pub(super) fn global_provider_list<'a>(
    query: &HashMap<String, String>,
    providers: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> Response {
    let mut providers: Vec<_> = providers.collect();
    providers.sort_by_key(|(id, _, _)| id.to_ascii_lowercase());
    providers.truncate(LIMIT_PER_PROJECT as usize);
    let data = providers
        .into_iter()
        .map(|(id, name, description)| json!({ "_id": id, "name": name, "description": description }))
        .collect();
    entity_list_answer(query, data)
}

pub(super) async fn handle_global_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(PathId(provider_id)): Path<PathId>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.is_none() && p.is_enabled);
    let Some(provider) = provider else {
        return gone_provider(&state, &query, "Global SSO Config not found");
    };
    assert_saml_provider_startable(&provider, true)?;
    let sp = SamlServiceProvider::for_global_sso(
        state.config.protocol,
        &state.config.host,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

/// `GET` or `POST /global-idp-login/{globalSsoId}`: where a server-wide
/// SAML provider sends the person back (`GlobalSSO.ts`
/// `loginUserWithGlobalSso`). A sign-in the mobile app started is sent
/// back to the app, whatever stops it before anyone is signed in.
pub(super) async fn handle_global_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(provider_id)): Path<PathId>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let fields = posted_fields(&headers, &body)?;
    let Ok(saml_response) = posted_saml_response(&fields) else {
        let is_mobile = is_mobile_sso_request(&query, &fields, None);
        let for_the_app = ("sso_failed", NO_SAML_RESPONSE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, "SAMLResponse not found");
    };
    let cookies = request_cookies(&headers);
    let intent = cookies.get(&MobileSsoHandOff::intent_cookie_name(&provider_id));
    let is_mobile = is_mobile_sso_request(&query, &fields, intent.map(String::as_str));
    let relay_state = fields.get("RelayState").and_then(Value::as_str);
    let answer = sign_in_with_global_saml(
        &state,
        &provider_id,
        &headers,
        &meta,
        saml_response,
        relay_state,
        is_mobile,
    )
    .await;
    Ok(forgetting_the_app(is_mobile, answer, &provider_id, &meta))
}

/// The rest of a global SAML callback, once who started the sign-in is read.
async fn sign_in_with_global_saml(
    state: &IdentityAppState,
    provider_id: &str,
    headers: &HeaderMap,
    meta: &RequestMeta,
    saml_response: &str,
    relay_state: Option<&str>,
    is_mobile: bool,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(provider_id)
        .await?
        .filter(|p| p.owner_id.is_none() && p.is_enabled);
    let Some(provider) = provider else {
        let for_the_app = ("provider_unavailable", PROVIDER_UNAVAILABLE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, "Global SSO Config not found");
    };
    if provider.issuer_url.is_empty() {
        let for_the_app = ("provider_misconfigured", NO_ISSUER_URL_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, "Issuer URL not found");
    }
    if provider.public_certificate_pem.is_empty() {
        let for_the_app = ("provider_misconfigured", NO_CERTIFICATE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, "Public Certificate not found");
    }
    let sp =
        SamlServiceProvider::for_global_sso(state.config.protocol, &state.config.host, provider_id);
    let now = Utc::now();
    let verified = match verify_posted_response(&provider, &sp, saml_response, now).await {
        Ok(verified) => verified,
        Err(refusal) => {
            tracing::error!(%refusal, "A global SSO response was not verified.");
            let for_the_app = ("invalid_assertion", UNVERIFIED_RESPONSE_FOR_THE_APP);
            return send_back_to_app_or(is_mobile, for_the_app, refusal);
        }
    };
    if let Err(refusal) =
        assert_saml_issuer(&provider.issuer_url, &verified, SAML_ISSUER_MISMATCH, true)
    {
        let for_the_app = ("issuer_mismatch", UNEXPECTED_ISSUER_FOR_THE_APP);
        return send_back_to_app_or(is_mobile, for_the_app, refusal);
    }
    let resolved_provider_id = provider.id.as_str();
    let claimed = SamlAssertionOneTimeUse::claim(
        state.challenges.as_ref(),
        SamlProviderKind::GlobalSso,
        resolved_provider_id,
        &verified,
        now,
    )
    .await;
    if let Err(refusal) = claimed {
        let said = refusal.to_string();
        return send_back_to_app_or(is_mobile, ("invalid_assertion", &said), refusal);
    }

    let saml_sign_in = saml_sign_in_for_sign_out(&provider, "GlobalSSO", &verified);
    let requested_at = verified.in_response_to.as_deref().and_then(|id| {
        read_saml_sign_in_again_request_id(
            &state.config.token_signing_key,
            resolved_provider_id,
            id,
            now,
        )
    });
    let sign_in_again = sign_in_again_outcome(
        ("Global SSO", resolved_provider_id),
        requested_at,
        verified.authn_instant,
        now,
    );
    complete_global_sso_login(
        state,
        GlobalSsoCompletion {
            provider_id: resolved_provider_id,
            provider_name: &provider.name,
            provider_type: "GlobalSSO",
            disable_sign_up_with_sso: provider.disable_sign_up_with_sso,
            attachments: &provider.global_attachments,
            email: &verified.email,
            name: verified.name.as_deref(),
            headers,
            meta,
            relay_state,
            oidc_mobile_flow: None,
            provider_sign_in: saml_sign_in.map(ProviderSignIn::Saml),
            sign_in_again,
        },
    )
    .await
}

/// What the mobile app is told when a global SAML sign-in it started stops
/// (`GlobalSSO.ts`): the identity provider sent no response...
pub(super) const NO_SAML_RESPONSE_FOR_THE_APP: &str =
    "Your identity provider did not return a sign-in response. Please try again.";
/// ...the provider is gone or off...
pub(super) const PROVIDER_UNAVAILABLE_FOR_THE_APP: &str =
    "This SSO provider is no longer available. Please contact your administrator.";
/// ...it has no Issuer URL...
pub(super) const NO_ISSUER_URL_FOR_THE_APP: &str =
    "This SSO provider is missing its issuer URL. Please contact your administrator.";
/// ...or no certificate...
pub(super) const NO_CERTIFICATE_FOR_THE_APP: &str =
    "This SSO provider is missing its certificate. Please contact your administrator.";
/// ...its response was not verified...
pub(super) const UNVERIFIED_RESPONSE_FOR_THE_APP: &str =
    "We could not verify the response from your identity provider. Please try again.";
/// ...or another provider made it.
pub(super) const UNEXPECTED_ISSUER_FOR_THE_APP: &str =
    "The response came from an unexpected identity provider. Please contact your administrator.";

/// What a session keeps of the response it was signed in with, for signing out at the provider or
/// by it: nothing, unless **Sign Out of the Identity Provider Too** is on
/// (`IdentityProviderSignOut.forSamlSignIn`).
fn saml_sign_in_for_sign_out(
    provider: &SamlProviderConfig,
    provider_type: &str,
    verified: &crate::saml::VerifiedSamlResponse,
) -> Option<SamlSessionSignIn> {
    if !provider.sign_out_of_identity_provider {
        return None;
    }
    let (name_id, session_index) = (verified.name_id.clone(), verified.session_index.clone());
    SamlSessionSignIn::read(provider_type, &provider.id, name_id, session_index)
}

/// The SAML response an identity provider posted (`req.body.SAMLResponse`),
/// or Node's refusal when there is none.
pub(super) fn posted_saml_response(fields: &Value) -> Result<&str, AuthError> {
    Some(text_of(fields, "SAMLResponse"))
        .filter(|response| !response.is_empty())
        .ok_or_else(|| AuthError::BadData("SAMLResponse not found".to_string()))
}

/// What a project's or status page's SAML provider needs before its
/// response is read, in Node's order and words: its Issuer URL, Sign On URL
/// and certificate.
pub(super) fn assert_saml_provider_verifiable(
    provider: &SamlProviderConfig,
) -> Result<(), AuthError> {
    let missing = if provider.issuer_url.is_empty() {
        "Issuer URL not found"
    } else if provider.sign_on_url.is_empty() {
        "Sign on URL not found"
    } else if provider.public_certificate_pem.is_empty() {
        "Public Certificate not found"
    } else {
        return Ok(());
    };
    Err(AuthError::BadData(missing.to_string()))
}

/// Whether a sign-in is one the mobile app started (`isMobileSsoRequest`):
/// `mobile=true` in the address, a RelayState of `mobile` or `mobile:<flow>`
/// in the body or the address, or the intent cookie its start left - `true`,
/// or a flow's ID.
pub(super) fn is_mobile_sso_request(
    query: &HashMap<String, String>,
    fields: &Value,
    intent: Option<&str>,
) -> bool {
    let is_mobile_relay_state = |relay_state: Option<&str>| {
        relay_state.is_some_and(|state| state == "mobile" || state.starts_with("mobile:"))
    };
    query.get("mobile").is_some_and(|mobile| mobile == "true")
        || is_mobile_relay_state(fields.get("RelayState").and_then(Value::as_str))
        || is_mobile_relay_state(query.get("RelayState").map(String::as_str))
        || intent.is_some_and(|intent| intent == "true" || is_valid_b64url_32(intent))
}

/// A sign-in refused with `refusal`: for one the mobile app started, on the
/// app's deep link with `for_the_app`'s error and words
/// (`respondToMobileSsoFailure`).
pub(super) fn send_back_to_app_or(
    is_mobile: bool,
    for_the_app: (&str, &str),
    refusal: AuthError,
) -> Result<Response, AuthError> {
    if is_mobile {
        let (error, description) = for_the_app;
        return found(&MobileSsoHandOff::build_error_url(error, Some(description)));
    }
    Err(refusal)
}

/// `send_back_to_app_or`, refusing with `refusal`'s words.
pub(super) fn refuse_sign_in(
    is_mobile: bool,
    for_the_app: (&str, &str),
    refusal: &str,
) -> Result<Response, AuthError> {
    send_back_to_app_or(
        is_mobile,
        for_the_app,
        AuthError::BadData(refusal.to_string()),
    )
}

pub(super) async fn handle_project_saml_slo_get(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(project_id), PathId(provider_id))): Path<(PathId, PathId)>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let sp = SamlServiceProvider::for_project_sso(
        state.config.protocol,
        &state.config.host,
        &project_id,
        &provider_id,
    );
    handle_saml_slo_common(
        &state,
        "ProjectSSO",
        &provider_id,
        Some(&project_id),
        &sp,
        ArrivedSignOut {
            query: raw_query.as_deref(),
            form: None,
            from: meta.client_ip.as_deref(),
        },
    )
    .await
}

pub(super) async fn handle_project_saml_slo_post(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(project_id), PathId(provider_id))): Path<(PathId, PathId)>,
    RawQuery(raw_query): RawQuery,
    form: Result<Form<SamlSloForm>, FormRejection>,
) -> Response {
    let sp = SamlServiceProvider::for_project_sso(
        state.config.protocol,
        &state.config.host,
        &project_id,
        &provider_id,
    );
    handle_saml_slo_common(
        &state,
        "ProjectSSO",
        &provider_id,
        Some(&project_id),
        &sp,
        ArrivedSignOut {
            query: raw_query.as_deref(),
            form: posted_sign_out_message(form),
            from: meta.client_ip.as_deref(),
        },
    )
    .await
}

pub(super) async fn handle_global_saml_slo_get(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(PathId(provider_id)): Path<PathId>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let sp = SamlServiceProvider::for_global_sso(
        state.config.protocol,
        &state.config.host,
        &provider_id,
    );
    handle_saml_slo_common(
        &state,
        "GlobalSSO",
        &provider_id,
        None,
        &sp,
        ArrivedSignOut {
            query: raw_query.as_deref(),
            form: None,
            from: meta.client_ip.as_deref(),
        },
    )
    .await
}

pub(super) async fn handle_global_saml_slo_post(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(PathId(provider_id)): Path<PathId>,
    RawQuery(raw_query): RawQuery,
    form: Result<Form<SamlSloForm>, FormRejection>,
) -> Response {
    let sp = SamlServiceProvider::for_global_sso(
        state.config.protocol,
        &state.config.host,
        &provider_id,
    );
    handle_saml_slo_common(
        &state,
        "GlobalSSO",
        &provider_id,
        None,
        &sp,
        ArrivedSignOut {
            query: raw_query.as_deref(),
            form: posted_sign_out_message(form),
            from: meta.client_ip.as_deref(),
        },
    )
    .await
}

/// A sign-out message as a person's browser brings it to a provider's Single Logout URL.
#[derive(Debug)]
pub(super) struct ArrivedSignOut<'a> {
    query: Option<&'a str>,
    form: Option<SamlSloForm>,
    /// The browser's address, which the audit log names for each session it ends.
    from: Option<&'a str>,
}

/// The posted form, when it carries a sign-out message (Node's
/// `SamlSingleLogout.readMessage`): a POST without one is read from its
/// query, as an HTTP-Redirect message is. Only a form is read: the HTTP-POST
/// binding posts one (SAML 2.0 Bindings 3.5.4). Node's JSON parser would
/// also hand `readMessage` the fields of a JSON body, which no identity
/// provider sends.
pub(super) fn posted_sign_out_message(
    form: Result<Form<SamlSloForm>, FormRejection>,
) -> Option<SamlSloForm> {
    form.ok()
        .map(|Form(form)| form)
        .filter(|form| form.saml_request.is_some() || form.saml_response.is_some())
}

/// Ends the sessions of the person a provider's verified sign-out request
/// names that a browser sign-in through that provider gave, and that the
/// request names (Node's `SamlSingleLogoutEndpoint.endSessionsNamedBy`):
/// never the person's other sessions, so a provider can end no session
/// another sign-in gave. The audit log names the address `signed_out_from`.
pub(super) async fn end_sessions_named_by(
    state: &IdentityAppState,
    provider_type: &str,
    provider_id: &str,
    request: &crate::saml::VerifiedLogoutRequest,
    signed_out_from: Option<&str>,
) -> Result<(), AuthError> {
    let Some(user) = state.store.find_user_by_email(&request.name_id).await? else {
        return Ok(());
    };
    let named = state
        .store
        .list_user_sessions(&user.id)
        .await?
        .into_iter()
        .filter(|session| {
            session.saml_sign_in.as_ref().is_some_and(|sign_in| {
                sign_in.is_named_by(
                    provider_type,
                    provider_id,
                    &request.name_id,
                    &request.session_indexes,
                )
            })
        });
    for session in named {
        state
            .store
            .revoke_session(&session.id, Some(&user.id), signed_out_from)
            .await?;
    }
    Ok(())
}

/// Whether `id` is an ID in the hyphenated UUID form, any case (Node's
/// `ObjectID.isValidUUID`).
pub(crate) fn is_object_id(id: &str) -> bool {
    id.len() == 36 && Uuid::try_parse(id).is_ok()
}

/// The SAML provider a sign-out message at its Single Logout URL is for, and
/// its Sign Out URL, trimmed, as Node's
/// `IdentityProviderSignOut.findSamlProviderThatSignsOut` finds it: the path
/// names it by UUIDs, and it is on, the path's project's own (or global),
/// with "Sign Out of the Identity Provider Too" on, a Sign Out URL a browser
/// may be sent to, an Issuer and a certificate. A provider set up without
/// the switch takes no sign-out.
pub(super) async fn find_saml_provider_that_signs_out(
    state: &IdentityAppState,
    provider_id: &str,
    owner_id: Option<&str>,
) -> Result<Option<(SamlProviderConfig, String)>, AuthError> {
    if !is_object_id(provider_id) || owner_id.is_some_and(|id| !is_object_id(id)) {
        return Ok(None);
    }
    Ok(state
        .store
        .find_saml_provider_to_sign_out(provider_id)
        .await?
        .and_then(|provider| {
            let sign_out_url = provider
                .sign_out_url
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_string();
            (provider.is_enabled
                && provider.owner_id.as_deref() == owner_id
                && provider.sign_out_of_identity_provider
                && is_usable_single_logout_url(&sign_out_url)
                && !provider.issuer_url.is_empty()
                && !provider.public_certificate_pem.is_empty())
            .then_some((provider, sign_out_url))
        }))
}

/// Answers a SAML sign-out message for the provider `provider_id` of the
/// project `owner_id` (`None` for a global provider) as Node's
/// `SamlSingleLogoutEndpoint.handle` does, with its no-cache headers on
/// every answer.
pub(super) async fn handle_saml_slo_common(
    state: &IdentityAppState,
    provider_type: &str,
    provider_id: &str,
    owner_id: Option<&str>,
    sp: &SamlServiceProvider,
    arrived: ArrivedSignOut<'_>,
) -> Response {
    let taken = take_saml_sign_out(state, provider_type, provider_id, owner_id, sp, arrived).await;
    let mut answer = taken.unwrap_or_else(IntoResponse::into_response);
    message_page::set_no_cache_headers(&mut answer);
    answer
}

/// Node's `SamlSingleLogoutEndpoint`: for a provider that does not sign
/// people out, the page that says so. A `LogoutResponse` that confirms the
/// sign-out OneUptime sent sends the browser to the sign-in page, and one
/// that does not, or a message that cannot be read, to the page that says
/// the identity provider did not confirm it. A `LogoutRequest` that is
/// verified ends the sessions it names that this provider gave, and is
/// answered at the provider's Sign Out URL with a signed `LogoutResponse`:
/// `Success`, or `Responder` when they could not be ended. One that is not
/// verified ends nothing, and is answered `Requester` when it has an ID to
/// answer to, or with the page that says it was refused. Nothing here
/// touches the browser's cookies: a sign-out names sessions, not a browser.
pub(super) async fn take_saml_sign_out(
    state: &IdentityAppState,
    provider_type: &str,
    provider_id: &str,
    owner_id: Option<&str>,
    sp: &SamlServiceProvider,
    arrived: ArrivedSignOut<'_>,
) -> Result<Response, AuthError> {
    let Some((provider, idp_sign_out_url)) =
        find_saml_provider_that_signs_out(state, provider_id, owner_id).await?
    else {
        // The path's provider ID is logged only when it is one: anything
        // else in it is the sender's.
        let logged_id = if is_object_id(provider_id) {
            provider_id
        } else {
            "(not a provider ID)"
        };
        tracing::warn!(provider_type, provider_id = %logged_id, "A SAML sign-out message arrived for a provider that does not exist, is off, or does not sign people out.");
        return Ok(message_page::response(
            SAML_SIGN_OUT_NOT_SET_UP_TITLE,
            SAML_SIGN_OUT_NOT_SET_UP_MESSAGE,
        ));
    };
    let sp_key = state.saml_signing_key().await?.ok_or_else(|| {
        AuthError::ServiceUnavailable("SAML signing key not configured.".to_string())
    })?;
    let sp_key = &sp_key;
    // Project and global providers, the only ones signed out here, always
    // have a Single Logout URL.
    let slo_url = sp.single_logout_url.as_deref().unwrap_or_default();
    let now = Utc::now();
    let not_taken = |err: &AuthError| {
        tracing::warn!(provider_type, provider_id, reason = %err, "A SAML sign-out message was not taken.");
    };

    let read = match arrived.form {
        Some(form) => SamlSingleLogout::read_post_message(
            form.saml_request.as_deref(),
            form.saml_response.as_deref(),
            form.relay_state.as_deref(),
        ),
        None => SamlSingleLogout::read_redirect_message(arrived.query.unwrap_or_default()),
    };
    let message = match read {
        Ok(message) => message,
        Err(err) => {
            not_taken(&err);
            return Ok(message_page::response(
                SAML_SIGN_OUT_NOT_CONFIRMED_TITLE,
                SAML_SIGN_OUT_NOT_CONFIRMED_MESSAGE,
            ));
        }
    };
    // Sent as built: the signature covers the query exactly as it is written.
    let answer_request = |in_response_to: &str, status_code: &str| {
        SamlSingleLogout::build_logout_response_url(
            &idp_sign_out_url,
            &sp.entity_id,
            in_response_to,
            status_code,
            SamlSingleLogout::relay_state_to_echo(message.relay_state.as_deref()),
            sp_key,
            now,
        )
        .and_then(|url| found(&url))
    };

    match SamlSingleLogout::verify_received_message_with_policy(
        &message,
        provider_type,
        provider_id,
        &provider.issuer_url,
        slo_url,
        &provider.public_certificate_pem,
        sp_key,
        now,
        provider.algorithm_policy(),
    ) {
        Ok(Err(_confirmed)) => found(&format!(
            "{}{}/accounts",
            state.config.protocol.as_prefix(),
            state.config.host
        )),
        Ok(Ok(request)) => {
            let ended =
                end_sessions_named_by(state, provider_type, provider_id, &request, arrived.from);
            let status_code = match ended.await {
                Ok(()) => SAML_STATUS_SUCCESS,
                Err(err) => {
                    tracing::error!(provider_type, provider_id, reason = %err, "Could not end the sessions a SAML sign-out request named.");
                    SAML_STATUS_RESPONDER
                }
            };
            answer_request(&request.id, status_code)
        }
        Err(err) => {
            not_taken(&err);
            match (message.kind, SamlSingleLogout::peek_request_id(&message)) {
                (SamlLogoutMessageKind::Request, Some(id)) => {
                    answer_request(&id, SAML_STATUS_REQUESTER)
                }
                (SamlLogoutMessageKind::Request, None) => Ok(message_page::response(
                    SAML_SIGN_OUT_REQUEST_REFUSED_TITLE,
                    SAML_SIGN_OUT_REQUEST_REFUSED_MESSAGE,
                )),
                (SamlLogoutMessageKind::Response, _) => Ok(message_page::response(
                    SAML_SIGN_OUT_NOT_CONFIRMED_TITLE,
                    SAML_SIGN_OUT_NOT_CONFIRMED_MESSAGE,
                )),
            }
        }
    }
}

/// The query parameter the Dashboard's Sign In Again opens a provider's
/// sign-in with (`REAUTHENTICATE_QUERY_PARAM`).
pub(super) const REAUTHENTICATE_QUERY_PARAM: &str = "reauthenticate";

/// Whether this sign-in is a Sign In Again (`SignInAgain.isRequested`): the
/// provider is asked to have the person sign in afresh.
pub(super) fn is_sign_in_again_requested(query: &HashMap<String, String>) -> bool {
    query.get(REAUTHENTICATE_QUERY_PARAM).map(String::as_str) == Some("true")
}

/// Express's `res.redirect(url)`: `302 Found`, to `location` as it is.
pub(super) fn found(location: &str) -> Result<Response, AuthError> {
    let location = HeaderValue::from_str(location)
        .ok()
        .ok_or(AuthError::Internal(
            "A redirect address is not a header value.".to_string(),
        ))?;
    Ok((StatusCode::FOUND, [(http::header::LOCATION, location)]).into_response())
}

pub(super) async fn handle_status_page_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(status_page_id), PathId(provider_id))): Path<(PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(status_page_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData("SSO Config not found".to_string()))?;
    sign_in_resource(
        &state,
        PrivateResourceKind::StatusPage,
        &status_page_id,
        &meta,
    )
    .await?;
    assert_saml_provider_startable(&provider, false)?;
    let sp = SamlServiceProvider::for_status_page_sso(
        state.config.protocol,
        &state.config.host,
        &status_page_id,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

/// `POST /status-page-idp-login/{statusPageId}/{statusPageSsoId}`: where a
/// status page's SAML provider sends the person back (`StatusPageSSO.ts`).
/// No response is refused as the project's ACS refuses it, where Node's
/// fails on it with a 500.
pub(super) async fn handle_status_page_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(status_page_id), PathId(provider_id))): Path<(PathId, PathId)>,
    headers: HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let fields = posted_fields(&headers, &body)?;
    let saml_response = posted_saml_response(&fields)?;
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(status_page_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData("SSO Config not found".to_string()))?;
    assert_saml_provider_verifiable(&provider)?;
    let sp = SamlServiceProvider::for_status_page_sso(
        state.config.protocol,
        &state.config.host,
        &status_page_id,
        &provider_id,
    );
    finish_private_saml_acs(
        &state,
        PrivateResourceKind::StatusPage,
        SamlProviderKind::StatusPageSso,
        &status_page_id,
        &provider,
        &sp,
        saml_response,
        &meta,
    )
    .await
}

pub(super) async fn handle_dashboard_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(dashboard_id), PathId(provider_id))): Path<(PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let kind = PrivateResourceKind::Dashboard;
    sign_in_resource(&state, kind, &dashboard_id, &meta).await?;
    let provider = private_saml_provider(&state, kind, &dashboard_id, &provider_id).await?;
    if provider.sign_on_url.is_empty() {
        return Err(PrivateSamlProblem::NoSignOnUrl.refusal(kind));
    }
    let sp = SamlServiceProvider::for_dashboard_sso(
        state.config.protocol,
        &state.config.host,
        &dashboard_id,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

pub(super) async fn handle_dashboard_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(dashboard_id), PathId(provider_id))): Path<(PathId, PathId)>,
    headers: HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let sp = SamlServiceProvider::for_dashboard_sso(
        state.config.protocol,
        &state.config.host,
        &dashboard_id,
        &provider_id,
    );
    complete_private_saml_acs(
        &state,
        PrivateResourceKind::Dashboard,
        SamlProviderKind::DashboardSso,
        &dashboard_id,
        &provider_id,
        &sp,
        &posted_fields(&headers, &body)?,
        &meta,
    )
    .await
}

pub(super) async fn handle_form_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(form_id), PathId(provider_id))): Path<(PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let kind = PrivateResourceKind::Form;
    sign_in_resource(&state, kind, &form_id, &meta).await?;
    let provider = private_saml_provider(&state, kind, &form_id, &provider_id).await?;
    if provider.sign_on_url.is_empty() {
        return Err(PrivateSamlProblem::NoSignOnUrl.refusal(kind));
    }
    let sp = SamlServiceProvider::for_form_sso(
        state.config.protocol,
        &state.config.host,
        &form_id,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

pub(super) async fn handle_form_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(form_id), PathId(provider_id))): Path<(PathId, PathId)>,
    headers: HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let sp = SamlServiceProvider::for_form_sso(
        state.config.protocol,
        &state.config.host,
        &form_id,
        &provider_id,
    );
    complete_private_saml_acs(
        &state,
        PrivateResourceKind::Form,
        SamlProviderKind::FormSso,
        &form_id,
        &provider_id,
        &sp,
        &posted_fields(&headers, &body)?,
        &meta,
    )
    .await
}

/// Where the SAML provider of a dashboard or a form sends its visitor back, `fields` being what it
/// posted: the response is there, its provider on and complete, and then as for a status page.
#[allow(clippy::too_many_arguments)]
pub(super) async fn complete_private_saml_acs(
    state: &IdentityAppState,
    res_kind: PrivateResourceKind,
    saml_kind: SamlProviderKind,
    resource_id: &str,
    provider_id: &str,
    sp: &SamlServiceProvider,
    fields: &Value,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let saml_response_b64 = text_of(fields, "SAMLResponse");
    if saml_response_b64.is_empty() {
        return Err(PrivateSamlProblem::NoResponse.refusal(res_kind));
    }
    let provider = private_saml_provider(state, res_kind, resource_id, provider_id).await?;
    let parts = [
        (&provider.issuer_url, PrivateSamlProblem::NoIssuerUrl),
        (&provider.sign_on_url, PrivateSamlProblem::NoSignOnUrl),
        (
            &provider.public_certificate_pem,
            PrivateSamlProblem::NoCertificate,
        ),
    ];
    if let Some((_, problem)) = parts.into_iter().find(|(part, _)| part.is_empty()) {
        return Err(problem.refusal(res_kind));
    }
    let finish = finish_private_saml_acs;
    finish(
        state,
        res_kind,
        saml_kind,
        resource_id,
        &provider,
        sp,
        saml_response_b64,
        meta,
    )
    .await
}

/// The rest of a private resource's SAML sign-in, its provider found:
/// the response verified, from the provider's own Issuer and never used
/// before, then the person signed in to `resource_id`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn finish_private_saml_acs(
    state: &IdentityAppState,
    res_kind: PrivateResourceKind,
    saml_kind: SamlProviderKind,
    resource_id: &str,
    provider: &SamlProviderConfig,
    sp: &SamlServiceProvider,
    saml_response_b64: &str,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let now = Utc::now();
    let verified = verify_posted_response(provider, sp, saml_response_b64, now).await?;
    let mismatch = match res_kind {
        PrivateResourceKind::StatusPage => SAML_ISSUER_MISMATCH,
        PrivateResourceKind::Dashboard => DASHBOARD_SAML_ISSUER_MISMATCH,
        PrivateResourceKind::Form => FORM_SAML_ISSUER_MISMATCH,
    };
    assert_saml_issuer(&provider.issuer_url, &verified, mismatch, false)?;
    SamlAssertionOneTimeUse::claim(
        state.challenges.as_ref(),
        saml_kind,
        &provider.id,
        &verified,
        now,
    )
    .await?;
    sign_in_resource(state, res_kind, resource_id, meta).await?;
    issue_private_sso_login_code_redirect(
        state,
        res_kind,
        resource_id,
        &verified.email,
        PrivateSsoBinding {
            method: PrivateSsoMethod::Saml,
            provider_id: provider.id.clone(),
        },
        &provider.name,
    )
    .await
}

/// What a project, global or status page SAML sign-in answers when the
/// assertion's Issuer is not the provider's (Node's `SSO.ts`, `GlobalSSO.ts`
/// and `StatusPageSSO.ts`).
pub(super) const SAML_ISSUER_MISMATCH: &str = "Issuer URL does not match";
/// `DashboardSSO.ts`'s words for the same.
pub(super) const DASHBOARD_SAML_ISSUER_MISMATCH: &str = "The identity provider that signed this response is not the one this dashboard trusts. Ask the dashboard's team to check the provider's Issuer URL.";
/// `FormSSO.ts`'s words for the same.
pub(super) const FORM_SAML_ISSUER_MISMATCH: &str = "The identity provider that signed this response is not the one this form trusts. Ask the form's team to check the provider's Issuer URL.";

/// Refuses a verified assertion whose Issuer is not, character for
/// character, the provider's configured Issuer URL (Node's
/// `issuerURL.toString() !== issuerUrl`), before it is claimed or anyone is
/// looked up; the project and global routes log both, as Node does.
pub(super) fn assert_saml_issuer(
    configured: &str,
    verified: &crate::saml::VerifiedSamlResponse,
    mismatch: &str,
    is_logged: bool,
) -> Result<(), AuthError> {
    let asserted = verified.issuer_url.as_str();
    if configured == asserted {
        return Ok(());
    }
    if is_logged {
        let said = format!("It should be {configured} but it is {asserted}");
        tracing::error!("Issuer URL does not match. {said}");
    }
    Err(AuthError::BadData(mismatch.to_string()))
}

/// Who `provider` says signed in, in the response `b64` that a browser posted. A long one is
/// read out of the way of what else waits for this thread.
async fn verify_posted_response(
    provider: &SamlProviderConfig,
    sp: &SamlServiceProvider,
    b64: &str,
    now: DateTime<Utc>,
) -> Result<crate::saml::VerifiedSamlResponse, AuthError> {
    let xml = decode_saml_response_b64(b64)?;
    let verify = || {
        verify_saml_response_with_policy(
            &xml,
            &provider.public_certificate_pem,
            sp,
            now,
            provider.algorithm_policy(),
        )
    };
    ou_runtime::turns::out_of_the_way(xml.len(), verify).await
}

fn decode_saml_response_b64(b64: &str) -> Result<String, AuthError> {
    let raw = decode_message_base64(b64)
        .ok_or_else(|| AuthError::BadData("Invalid base64 SAMLResponse.".to_string()))?;
    String::from_utf8(raw)
        .map_err(|_| AuthError::BadData("SAMLResponse is not valid UTF-8.".to_string()))
}

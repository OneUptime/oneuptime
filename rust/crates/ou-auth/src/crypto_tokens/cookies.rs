//! Exact OneUptime cookie definitions, `Set-Cookie` builders, and cookie removal helpers.

use super::*;

// ============================================================================
// 4. Exact OneUptime Cookie Definitions & Set-Cookie Builders
// ============================================================================

/// Exact cookie names matching `CookieName.ts` and `Cookie.ts`.
pub mod cookie_names {
    /// User access token JWT cookie (`HttpOnly`).
    pub const USER_TOKEN: &str = "user-token";
    /// User opaque refresh token cookie (`HttpOnly`).
    pub const USER_REFRESH_TOKEN: &str = "user-refresh-token";
    /// User sign-out cookie (`HttpOnly`, `SameSite=Strict`, `Path=/identity/logout`).
    pub const USER_SIGN_OUT: &str = "user-sign-out";
    /// What the browser that signed up keeps of it until its address is verified: the sign-up's
    /// resend token (`HttpOnly`, `SameSite=Strict`, `Path=/identity/verify-email`).
    pub const USER_SIGN_UP: &str = "user-sign-up";
    /// Client-readable user ID cookie.
    pub const USER_ID: &str = "user-id";
    /// Client-readable user email cookie.
    pub const USER_EMAIL: &str = "user-email";
    /// Client-readable user display name cookie.
    pub const USER_NAME: &str = "user-name";
    /// Client-readable user timezone cookie.
    pub const USER_TIMEZONE: &str = "user-timezone";
    /// Client-readable master-admin indicator cookie.
    pub const USER_IS_MASTER_ADMIN: &str = "user-is-master-admin";
    /// Client-readable profile picture ID cookie.
    pub const USER_PROFILE_PIC_ID: &str = "user-profile-pic-id";
    /// Global SSO JWT cookie (`HttpOnly`).
    pub const GLOBAL_SSO_TOKEN: &str = "global-sso-token";
    /// Passkey anonymous login challenge cookie (`HttpOnly`, `SameSite=Strict`).
    pub const PASSKEY_LOGIN: &str = "oneuptime-passkey-login";

    /// Path for the user sign-out cookie (`POST /identity/logout`).
    pub const SESSION_SIGN_OUT_PATH: &str = "/identity/logout";
    /// Path for the user sign-up cookie (`POST /identity/verify-email`).
    pub const VERIFY_EMAIL_PATH: &str = "/identity/verify-email";
    /// Path prefix for status page sign-out cookies.
    pub const STATUS_PAGE_SIGN_OUT_PATH_PREFIX: &str = "/status-page-identity-api/logout";
    /// Path for public dashboard private user cookies.
    pub const PUBLIC_DASHBOARD_API_PATH: &str = "/public-dashboard-api";
    /// Path prefix for public dashboard private user sign-out cookies.
    pub const DASHBOARD_SIGN_OUT_PATH_PREFIX: &str = "/public-dashboard-api/private-user/logout";
    /// Path for form private user cookies.
    pub const FORM_API_PATH: &str = "/api/form";
    /// Path prefix for form private user sign-out cookies.
    pub const FORM_SIGN_OUT_PATH_PREFIX: &str = "/api/form/private-user/logout";

    /// Per-project SSO cookie name: `sso-<projectId>`.
    pub fn project_sso_cookie(project_id: &str) -> String {
        format!("sso-{project_id}")
    }

    /// Status page private user access token cookie: `user-token-<statusPageId>`.
    pub fn status_page_token_cookie(status_page_id: &str) -> String {
        format!("user-token-{status_page_id}")
    }

    /// Status page private user refresh token cookie: `user-refresh-token-<statusPageId>`.
    pub fn status_page_refresh_token_cookie(status_page_id: &str) -> String {
        format!("user-refresh-token-{status_page_id}")
    }

    /// Status page private user sign-out cookie: `user-sign-out-<statusPageId>`.
    pub fn status_page_sign_out_cookie(status_page_id: &str) -> String {
        format!("user-sign-out-{status_page_id}")
    }

    /// Status page master password cookie: `status-page-master-password-<statusPageId>`.
    pub fn status_page_master_password_cookie(status_page_id: &str) -> String {
        format!("status-page-master-password-{status_page_id}")
    }

    /// Status page sign-out cookie path: `/status-page-identity-api/logout/<statusPageId>`.
    pub fn status_page_sign_out_path(status_page_id: &str) -> String {
        format!("{STATUS_PAGE_SIGN_OUT_PATH_PREFIX}/{status_page_id}")
    }

    /// Dashboard private user access token cookie: `dashboard-private-user-token-<dashboardId>`.
    pub fn dashboard_private_user_token_cookie(dashboard_id: &str) -> String {
        format!("dashboard-private-user-token-{dashboard_id}")
    }

    /// Dashboard private user refresh token cookie: `dashboard-private-user-refresh-token-<dashboardId>`.
    pub fn dashboard_private_user_refresh_token_cookie(dashboard_id: &str) -> String {
        format!("dashboard-private-user-refresh-token-{dashboard_id}")
    }

    /// Dashboard private user sign-out cookie: `dashboard-private-user-sign-out-<dashboardId>`.
    pub fn dashboard_private_user_sign_out_cookie(dashboard_id: &str) -> String {
        format!("dashboard-private-user-sign-out-{dashboard_id}")
    }

    /// Dashboard sign-out cookie path: `/public-dashboard-api/private-user/logout/<dashboardId>`.
    pub fn dashboard_sign_out_path(dashboard_id: &str) -> String {
        format!("{DASHBOARD_SIGN_OUT_PATH_PREFIX}/{dashboard_id}")
    }

    /// Form private user access token cookie: `form-private-user-token-<formId>`.
    pub fn form_private_user_token_cookie(form_id: &str) -> String {
        format!("form-private-user-token-{form_id}")
    }

    /// Form private user refresh token cookie: `form-private-user-refresh-token-<formId>`.
    pub fn form_private_user_refresh_token_cookie(form_id: &str) -> String {
        format!("form-private-user-refresh-token-{form_id}")
    }

    /// Form private user sign-out cookie: `form-private-user-sign-out-<formId>`.
    pub fn form_private_user_sign_out_cookie(form_id: &str) -> String {
        format!("form-private-user-sign-out-{form_id}")
    }

    /// Form sign-out cookie path: `/api/form/private-user/logout/<formId>`.
    pub fn form_sign_out_path(form_id: &str) -> String {
        format!("{FORM_SIGN_OUT_PATH_PREFIX}/{form_id}")
    }
}

/// Cookie `SameSite` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    /// `SameSite=Lax` (default for most OneUptime cookies).
    Lax,
    /// `SameSite=Strict` (sign-out cookies, passkey challenge cookie).
    Strict,
    /// `SameSite=None` (requires `Secure`; used for HTTPS SAML mobile intent cookie).
    None,
}

impl SameSite {
    /// Wire header representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lax => "Lax",
            Self::Strict => "Strict",
            Self::None => "None",
        }
    }
}

/// Structured HTTP `Set-Cookie` builder matching OneUptime's `CookieUtil`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltCookie {
    /// Cookie name.
    pub name: String,
    /// Raw cookie value.
    pub value: String,
    /// Path attribute (default `"/"`).
    pub path: String,
    /// Optional `Max-Age` in seconds.
    pub max_age: Option<i64>,
    /// `HttpOnly` flag.
    pub http_only: bool,
    /// `SameSite` attribute.
    pub same_site: SameSite,
    /// `Secure` flag (automatically enabled on HTTPS or when `SameSite=None`).
    pub secure: bool,
}

impl BuiltCookie {
    /// Starts a new cookie with `Path=/`, `SameSite=Lax`, and `Secure` derived from `protocol`.
    pub fn new(name: impl Into<String>, value: impl Into<String>, protocol: HttpProtocol) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            path: "/".to_string(),
            max_age: None,
            http_only: false,
            same_site: SameSite::Lax,
            secure: protocol.is_https(),
        }
    }

    /// Builds a cookie that takes `name` away at `path`: no value, expiring at
    /// the epoch, as express's `res.clearCookie` writes it.
    pub fn removal(
        name: impl Into<String>,
        path: impl Into<String>,
        protocol: HttpProtocol,
        http_only: bool,
    ) -> Self {
        Self {
            name: name.into(),
            value: String::new(),
            path: path.into(),
            max_age: None,
            http_only,
            same_site: SameSite::Lax,
            secure: protocol.is_https(),
        }
    }

    /// Sets `HttpOnly`.
    pub fn http_only(mut self, enabled: bool) -> Self {
        self.http_only = enabled;
        self
    }

    /// Sets `SameSite` (automatically sets `Secure` when `SameSite::None`).
    pub fn same_site(mut self, same_site: SameSite) -> Self {
        self.same_site = same_site;
        if same_site == SameSite::None {
            self.secure = true;
        }
        self
    }

    /// Sets `Path`.
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// Sets `Max-Age` in seconds.
    pub fn max_age(mut self, seconds: i64) -> Self {
        self.max_age = Some(seconds.max(0));
        self
    }

    /// Formats the complete `Set-Cookie` header value.
    pub fn to_header_value(&self) -> String {
        self.to_header_value_at(Utc::now())
    }

    /// The `Set-Cookie` value as express's `res.cookie` writes it at `now`
    /// (cookie 0.7's `serialize`): the value URI-component encoded, then
    /// `Max-Age`, `Path`, `Expires` (`now` plus `Max-Age`; the epoch for a
    /// cookie taken away, as `res.clearCookie` writes it), `HttpOnly`,
    /// `Secure` and `SameSite`.
    pub fn to_header_value_at(&self, now: DateTime<Utc>) -> String {
        let mut out = format!(
            "{}={}",
            self.name,
            crate::saml::encode_uri_component(&self.value)
        );
        let expires = match self.max_age {
            Some(max_age) => {
                out.push_str(&format!("; Max-Age={max_age}"));
                now + chrono::Duration::seconds(max_age)
            }
            None => DateTime::<Utc>::UNIX_EPOCH,
        };
        out.push_str(&format!("; Path={}", self.path));
        if self.max_age.is_some() || self.value.is_empty() {
            out.push_str(&format!(
                "; Expires={}",
                expires.format("%a, %d %b %Y %H:%M:%S GMT")
            ));
        }
        if self.http_only {
            out.push_str("; HttpOnly");
        }
        if self.secure {
            out.push_str("; Secure");
        }
        out.push_str(&format!("; SameSite={}", self.same_site.as_str()));
        out
    }
}

/// Parameters for building the full user session cookie bundle (`CookieUtil.setUserCookie`).
#[derive(Clone)]
pub struct UserSessionCookieInput<'a> {
    /// User UUID.
    pub user_id: &'a str,
    /// User email.
    pub email: &'a str,
    /// User display name.
    pub name: &'a str,
    /// Optional timezone.
    pub timezone: Option<&'a str>,
    /// Whether master admin.
    pub is_master_admin: bool,
    /// Optional profile picture UUID.
    pub profile_pic_id: Option<&'a str>,
    /// Signed access token JWT (`user-session`).
    pub access_token: &'a str,
    /// Access token TTL in seconds.
    pub access_token_ttl_seconds: i64,
    /// Opaque refresh token.
    pub refresh_token: &'a str,
    /// Refresh token TTL in seconds.
    pub refresh_token_ttl_seconds: i64,
    /// Signed sign-out cookie JWT (`user-session-sign-out`).
    pub sign_out_token: &'a str,
    /// Protocol for `Secure` flag.
    pub protocol: HttpProtocol,
}

/// The access, refresh and sign-out tokens are credentials: none is printed.
impl std::fmt::Debug for UserSessionCookieInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserSessionCookieInput")
            .field("user_id", &self.user_id)
            .field("email", &self.email)
            .field("is_master_admin", &self.is_master_admin)
            .field("access_token_ttl_seconds", &self.access_token_ttl_seconds)
            .field("refresh_token_ttl_seconds", &self.refresh_token_ttl_seconds)
            .finish_non_exhaustive()
    }
}

/// Builds the full user session `Set-Cookie` bundle matching `CookieUtil.setUserCookie`.
pub fn build_user_session_cookies(input: &UserSessionCookieInput<'_>) -> Vec<BuiltCookie> {
    let p = input.protocol;
    let refresh_ttl = input.refresh_token_ttl_seconds.max(0);
    // What the pages show of the account, kept thirty days whatever the
    // session's own length; a value the account has not set is not sent.
    let shown = |name: &str, value: &str| {
        BuiltCookie::new(name, value, p).max_age(USER_DETAIL_COOKIE_TTL_SECONDS)
    };
    let mut cookies = vec![
        BuiltCookie::new(cookie_names::USER_TOKEN, input.access_token, p)
            .http_only(true)
            .max_age(input.access_token_ttl_seconds),
        BuiltCookie::new(cookie_names::USER_REFRESH_TOKEN, input.refresh_token, p)
            .http_only(true)
            .max_age(refresh_ttl),
        BuiltCookie::new(cookie_names::USER_SIGN_OUT, input.sign_out_token, p)
            .http_only(true)
            .same_site(SameSite::Strict)
            .path(cookie_names::SESSION_SIGN_OUT_PATH)
            .max_age(refresh_ttl),
        shown(cookie_names::USER_ID, input.user_id),
        shown(cookie_names::USER_EMAIL, input.email),
    ];
    let details = [
        (cookie_names::USER_NAME, Some(input.name)),
        (cookie_names::USER_TIMEZONE, input.timezone),
    ];
    for (name, value) in details {
        cookies.extend(value.filter(|v| !v.is_empty()).map(|v| shown(name, v)));
    }
    // Taken away from anyone who is not a master admin (any more).
    cookies.push(if input.is_master_admin {
        shown(cookie_names::USER_IS_MASTER_ADMIN, "true")
    } else {
        BuiltCookie::removal(cookie_names::USER_IS_MASTER_ADMIN, "/", p, false)
    });
    let picture = input.profile_pic_id.filter(|v| !v.is_empty());
    cookies.extend(picture.map(|pic| shown(cookie_names::USER_PROFILE_PIC_ID, pic)));
    cookies
}

/// How long the cookies the pages read the account's details from last:
/// thirty days (`CookieUtil.setUserCookie`).
pub const USER_DETAIL_COOKIE_TTL_SECONDS: i64 = 30 * 24 * 60 * 60;

/// Builds a per-project SSO cookie (`sso-<projectId>`).
pub fn build_project_sso_cookie(
    project_id: &str,
    sso_token: &str,
    ttl_seconds: i64,
    protocol: HttpProtocol,
) -> BuiltCookie {
    BuiltCookie::new(
        cookie_names::project_sso_cookie(project_id),
        sso_token,
        protocol,
    )
    .http_only(true)
    .max_age(ttl_seconds)
}

/// Builds the global SSO cookie (`global-sso-token`).
pub fn build_global_sso_cookie(
    global_sso_token: &str,
    ttl_seconds: i64,
    protocol: HttpProtocol,
) -> BuiltCookie {
    BuiltCookie::new(cookie_names::GLOBAL_SSO_TOKEN, global_sso_token, protocol)
        .http_only(true)
        .max_age(ttl_seconds)
}

/// Builds status page private user session cookies.
pub fn build_status_page_session_cookies(
    status_page_id: &str,
    access_token: &str,
    refresh_token: &str,
    sign_out_token: &str,
    access_ttl_seconds: i64,
    refresh_ttl_seconds: i64,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    vec![
        BuiltCookie::new(
            cookie_names::status_page_token_cookie(status_page_id),
            access_token,
            protocol,
        )
        .http_only(true)
        .max_age(access_ttl_seconds),
        BuiltCookie::new(
            cookie_names::status_page_refresh_token_cookie(status_page_id),
            refresh_token,
            protocol,
        )
        .http_only(true)
        .max_age(refresh_ttl_seconds),
        BuiltCookie::new(
            cookie_names::status_page_sign_out_cookie(status_page_id),
            sign_out_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::status_page_sign_out_path(status_page_id))
        .max_age(refresh_ttl_seconds),
    ]
}

/// Builds dashboard private user session cookies scoped to `/public-dashboard-api`.
pub fn build_dashboard_private_user_cookies(
    dashboard_id: &str,
    access_token: &str,
    refresh_token: &str,
    sign_out_token: &str,
    access_ttl_seconds: i64,
    refresh_ttl_seconds: i64,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    vec![
        BuiltCookie::new(
            cookie_names::dashboard_private_user_token_cookie(dashboard_id),
            access_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::PUBLIC_DASHBOARD_API_PATH)
        .max_age(access_ttl_seconds),
        BuiltCookie::new(
            cookie_names::dashboard_private_user_refresh_token_cookie(dashboard_id),
            refresh_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::PUBLIC_DASHBOARD_API_PATH)
        .max_age(refresh_ttl_seconds),
        BuiltCookie::new(
            cookie_names::dashboard_private_user_sign_out_cookie(dashboard_id),
            sign_out_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::dashboard_sign_out_path(dashboard_id))
        .max_age(refresh_ttl_seconds),
    ]
}

/// Builds form private user session cookies scoped to `/api/form`.
pub fn build_form_private_user_cookies(
    form_id: &str,
    access_token: &str,
    refresh_token: &str,
    sign_out_token: &str,
    access_ttl_seconds: i64,
    refresh_ttl_seconds: i64,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    vec![
        BuiltCookie::new(
            cookie_names::form_private_user_token_cookie(form_id),
            access_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::FORM_API_PATH)
        .max_age(access_ttl_seconds),
        BuiltCookie::new(
            cookie_names::form_private_user_refresh_token_cookie(form_id),
            refresh_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::FORM_API_PATH)
        .max_age(refresh_ttl_seconds),
        BuiltCookie::new(
            cookie_names::form_private_user_sign_out_cookie(form_id),
            sign_out_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::form_sign_out_path(form_id))
        .max_age(refresh_ttl_seconds),
    ]
}

/// Parses a `Cookie` header as Node's `cookie-parser` does (cookie 0.7's
/// `parse`): the first value of a name wins, surrounding double quotes are
/// dropped, and a value is URI-component decoded, or kept as sent when it is
/// not valid percent-encoding.
pub fn parse_cookie_header(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (key, value) in cookie_pairs(raw) {
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        map.entry(key.to_string()).or_insert_with(|| {
            percent_decode_str(value)
                .decode_utf8()
                .map_or_else(|_| value.to_string(), |decoded| decoded.into_owned())
        });
    }
    map
}

/// A `Cookie` header's name and value pairs as sent, without the spaces and
/// tabs around them; a pair without a name, or without `=`, is passed over.
pub(super) fn cookie_pairs(raw: &str) -> impl Iterator<Item = (&str, &str)> {
    raw.split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| {
            (
                key.trim_matches([' ', '\t']),
                value.trim_matches([' ', '\t']),
            )
        })
        .filter(|(key, _)| !key.is_empty())
}

/// The names of the cookies a `Cookie` header sends, each once, in the
/// order Node goes through `req.cookies` (`for ... in` over what cookie
/// 0.7's `parse` made): names that are array indexes first, from the
/// smallest, then the others in the order they first came.
pub fn cookie_names_in_order(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut names: Vec<&str> = cookie_pairs(raw)
        .map(|(name, _)| name)
        .filter(|name| seen.insert(*name))
        .collect();
    names.sort_by_key(|name| array_index(name).map_or((1, 0), |index| (0, index)));
    names.into_iter().map(ToString::to_string).collect()
}

/// `name` as a JavaScript array index: digits without a leading zero, for
/// a number below 2^32 - 1.
pub(super) fn array_index(name: &str) -> Option<u32> {
    let is_canonical = name == "0" || !name.starts_with('0');
    let is_digits = name.bytes().all(|b| b.is_ascii_digit());
    let index = name.parse::<u32>().ok()?;
    (is_canonical && is_digits && index < u32::MAX).then_some(index)
}

/// Whether express can write a cookie named `name`: cookie 0.7's
/// `serialize` takes RFC 7230 tokens only.
pub(crate) fn is_cookie_name(name: &str) -> bool {
    let is_token_char = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    !name.is_empty() && name.bytes().all(is_token_char)
}

/// What Node's `CookieUtil.removeAllCookies` sets: every cookie the
/// `Cookie` header sends taken away at `/`, the session's sign-out cookie
/// at its own path (`removeSessionSignOutCookie`), and the refresh token's
/// always, sent or not. A name express cannot write is passed over: Node's
/// throws on it, failing the answer with a 500.
pub fn build_all_cookies_removal(cookie_header: &str, protocol: HttpProtocol) -> Vec<BuiltCookie> {
    let mut removed: Vec<BuiltCookie> = cookie_names_in_order(cookie_header)
        .iter()
        .filter(|name| is_cookie_name(name))
        .map(|name| {
            if name == cookie_names::USER_SIGN_OUT {
                BuiltCookie::removal(name, cookie_names::SESSION_SIGN_OUT_PATH, protocol, true)
                    .same_site(SameSite::Strict)
            } else {
                BuiltCookie::removal(name, "/", protocol, false)
            }
        })
        .collect();
    let refresh_token = cookie_names::USER_REFRESH_TOKEN;
    removed.push(BuiltCookie::removal(refresh_token, "/", protocol, false));
    removed
}

/// What a status page's refused refresh sets (`endRefresh`): its access
/// and refresh token cookies taken away at `/`.
pub fn build_status_page_session_removal(
    status_page_id: &str,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    let names = [
        cookie_names::status_page_token_cookie(status_page_id),
        cookie_names::status_page_refresh_token_cookie(status_page_id),
    ];
    let removal = |name| BuiltCookie::removal(name, "/", protocol, false);
    names.into_iter().map(removal).collect()
}

/// What else a status page's sign-out takes away
/// (`removeStatusPageSessionCookies`): its sign-out cookie at its own path,
/// and the master password the browser was let in with.
pub fn build_status_page_sign_out_removal(
    status_page_id: &str,
    protocol: HttpProtocol,
) -> [BuiltCookie; 2] {
    let sign_out = cookie_names::status_page_sign_out_cookie(status_page_id);
    let sign_out_path = cookie_names::status_page_sign_out_path(status_page_id);
    let master_password = cookie_names::status_page_master_password_cookie(status_page_id);
    [
        BuiltCookie::removal(sign_out, &sign_out_path, protocol, true).same_site(SameSite::Strict),
        BuiltCookie::removal(master_password, "/", protocol, true),
    ]
}

/// What `CookieUtil.removeDashboardPrivateUserCookies` sets: a dashboard's
/// three session cookies taken away where they were set.
pub fn build_dashboard_private_user_removal(
    dashboard_id: &str,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    private_user_removal(
        [
            cookie_names::dashboard_private_user_token_cookie(dashboard_id),
            cookie_names::dashboard_private_user_refresh_token_cookie(dashboard_id),
        ],
        cookie_names::PUBLIC_DASHBOARD_API_PATH,
        (
            cookie_names::dashboard_private_user_sign_out_cookie(dashboard_id),
            cookie_names::dashboard_sign_out_path(dashboard_id),
        ),
        protocol,
    )
}

/// What `CookieUtil.removeFormPrivateUserCookies` sets: a form's three
/// session cookies taken away where they were set.
pub fn build_form_private_user_removal(form_id: &str, protocol: HttpProtocol) -> Vec<BuiltCookie> {
    private_user_removal(
        [
            cookie_names::form_private_user_token_cookie(form_id),
            cookie_names::form_private_user_refresh_token_cookie(form_id),
        ],
        cookie_names::FORM_API_PATH,
        (
            cookie_names::form_private_user_sign_out_cookie(form_id),
            cookie_names::form_sign_out_path(form_id),
        ),
        protocol,
    )
}

/// A dashboard's or form's session cookies taken away: its tokens at
/// `api_path`, its sign-out cookie at its own path, each `HttpOnly` and
/// `SameSite=Strict`.
pub(super) fn private_user_removal(
    tokens: [String; 2],
    api_path: &str,
    (sign_out, sign_out_path): (String, String),
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    let removal = |name: String, path: &str| {
        BuiltCookie::removal(name, path, protocol, true).same_site(SameSite::Strict)
    };
    let mut removed: Vec<BuiltCookie> = tokens
        .into_iter()
        .map(|name| removal(name, api_path))
        .collect();
    removed.push(removal(sign_out, &sign_out_path));
    removed
}

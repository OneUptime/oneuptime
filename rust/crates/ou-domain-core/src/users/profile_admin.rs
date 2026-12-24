//! UserAPI self and admin handlers.

use super::*;
use crate::account_emails::admin_profile_updated_email_content;
use ou_db_pg::typed_values::phone;
use ou_db_pg::{check_text_length, DbError};
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;

// ============================================================================
// UserAPI — Self & Admin Handlers
// ============================================================================

pub(crate) async fn require_user(
    state: &CoreDomainState,
    user_id: &str,
) -> Result<UserRecord, DomainError> {
    state
        .store
        .get_user(user_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("User not found.".to_string()))
}

pub(super) async fn is_two_factor_required_for(
    state: &CoreDomainState,
    user: &UserRecord,
) -> Result<bool, DomainError> {
    Ok(user.is_two_factor_auth_required
        || two_factor_is_required_of(state, two_factor_account(user)).await?)
}

pub(super) fn verified_two_factor_method_count(user: &UserRecord) -> usize {
    let apps = user
        .totp_authenticators
        .iter()
        .filter(|app| app.is_verified)
        .count();
    let keys = user
        .webauthn_credentials
        .iter()
        .filter(|key| key.is_verified)
        .count();
    apps + keys
}

pub(super) fn two_factor_auth_status_str(
    enabled_or_required: bool,
    verified_count: usize,
) -> &'static str {
    if !enabled_or_required {
        "NotEnabled"
    } else if verified_count > 0 {
        "EnabledConfigured"
    } else {
        "EnabledPendingSetup"
    }
}

pub(crate) async fn clear_two_factor_wrong_codes(state: &CoreDomainState, user_id: &str) {
    let Some(cache) = state.cache.as_ref() else {
        return;
    };
    for key in two_factor_wrong_codes::count_keys(user_id.trim()) {
        if let Err(err) = cache.delete(&key).await {
            tracing::warn!(error = %err, key = %key, "Failed to clear two-factor wrong-code counter");
        }
    }
}

pub(super) async fn sign_in_management(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let user = require_user(&state, &uid).await?;
    if user.is_master_admin {
        return Ok(no_cache_json(json!({
            "isManagedBySso": false,
            "ssoProviderNames": [],
            "localSignInProjectNames": [],
        })));
    }
    if state.store.get_global_config().await?.require_sso_for_login {
        return Ok(no_cache_json(json!({
            "isManagedBySso": true,
            "ssoProviderNames": [],
            "localSignInProjectNames": [],
        })));
    }
    let memberships = state.store.list_team_members_for_user(&user.id).await?;
    let project_ids: HashSet<String> = memberships
        .into_iter()
        .map(|m| m.project_id.to_ascii_lowercase())
        .collect();
    let mut sso_provider_names: Vec<String> = Vec::new();
    let mut local_sign_in_project_names: Vec<String> = Vec::new();
    let mut managing_projects = 0usize;
    for pid in project_ids {
        let Some(project) = state
            .store
            .get_project(&pid)
            .await?
            .filter(|p| !p.is_deleted)
        else {
            continue;
        };
        if project.require_sso_for_login && project.manage_sign_in_with_sso {
            managing_projects += 1;
            for provider in project
                .sso_providers
                .iter()
                .chain(project.oidc_providers.iter())
            {
                if provider.get("isEnabled").and_then(Value::as_bool) == Some(true) {
                    if let Some(name) = provider
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !sso_provider_names.iter().any(|existing| existing == name) {
                            sso_provider_names.push(name.to_string());
                        }
                    }
                }
            }
        } else if !project.name.trim().is_empty()
            && !local_sign_in_project_names
                .iter()
                .any(|existing| existing == project.name.trim())
        {
            local_sign_in_project_names.push(project.name.trim().to_string());
        }
    }
    sso_provider_names.sort();
    local_sign_in_project_names.sort();
    let is_managed_by_sso = managing_projects > 0 && local_sign_in_project_names.is_empty();
    Ok(no_cache_json(json!({
        "isManagedBySso": is_managed_by_sso,
        "ssoProviderNames": sso_provider_names,
        "localSignInProjectNames": local_sign_in_project_names,
    })))
}

pub(super) async fn two_factor_auth_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let user = require_user(&state, &uid).await?;
    let required = is_two_factor_required_for(&state, &user).await?;
    let verified_count = verified_two_factor_method_count(&user);
    let status = two_factor_auth_status_str(required, verified_count);
    Ok(no_cache_json(json!({
        "status": status,
        "verifiedMethodCount": verified_count,
    })))
}

/// Where the caller's session stands for Confirm it's you (Node's
/// `GET /user/reauthentication`).
pub(super) async fn get_reauthentication(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    let session = session_of(&props, ReauthenticationPurpose::OwnSignIn)?;
    let status = reauthentication::status(&state, &session).await?;
    Ok(no_cache_json(status))
}

/// The caller's session confirms it's theirs (Node's
/// `POST /user/reauthentication`). The body is never logged.
pub(super) async fn post_reauthentication(
    State(state): State<Arc<CoreDomainState>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    let session = session_of(&props, ReauthenticationPurpose::OwnSignIn)?;
    let proof = Proof::from_body(&payload);
    let client = client_ip(&state, &headers, peer);
    let until = reauthentication::confirm(&state, &session, &proof, &client).await?;
    Ok(no_cache_json(
        json!({ "confirmedUntil": iso_millis(until) }),
    ))
}

/// The options for a key's prompt (Node's
/// `POST /user/reauthentication/webauthn-options`).
pub(super) async fn reauthentication_webauthn_options(
    State(state): State<Arc<CoreDomainState>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    let session = session_of(&props, ReauthenticationPurpose::OwnSignIn)?;
    let client = client_ip(&state, &headers, peer);
    let options =
        reauthentication::webauthn_options(&state, &session, payload.get("kind"), &client).await?;
    Ok(no_cache_json(json!({ "options": options })))
}

pub(super) const MAX_BULK_USER_PROFILE_ROWS: usize = 500;
pub(super) const USER_PROJECTS_DEFAULT_LIMIT: usize = 10;

pub(super) const READER_LANGUAGE_CODES: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
    "hi", "fa", "ar",
];

pub(super) fn unsupported_user_language_message() -> String {
    format!(
        "Language must be one of: {}. Leave it empty for English.",
        READER_LANGUAGE_CODES.join(", ")
    )
}

pub(super) fn normalize_user_language_to_store(language: &str) -> Option<String> {
    let trimmed = language.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant")
        || lower.starts_with("zh-hant-")
        || lower.starts_with("zh_hant_")
    {
        return Some("zh-TW".to_string());
    }
    if lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_") {
        return Some("zh-CN".to_string());
    }
    if let Some(&exact) = READER_LANGUAGE_CODES
        .iter()
        .find(|&&code| code.eq_ignore_ascii_case(trimmed))
    {
        return Some(exact.to_string());
    }
    let base = lower.split(['-', '_']).next().unwrap_or_default();
    if matches!(base, "no" | "nb" | "nn") {
        return Some("no".to_string());
    }
    READER_LANGUAGE_CODES
        .iter()
        .find(|&&code| code == base)
        .map(|&code| code.to_string())
}

pub(super) fn is_valid_import_email(email: &str) -> bool {
    let trimmed = email.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

pub(super) struct CsvProfileRow {
    pub(super) row_number: usize,
    pub(super) email: String,
    pub(super) name: Option<String>,
    pub(super) phone: Option<String>,
    pub(super) timezone: Option<String>,
    pub(super) language: Option<String>,
}

pub(super) struct CsvProfileParseError {
    pub(super) row_number: usize,
    pub(super) email: String,
    pub(super) message: String,
}

pub(super) struct CsvProfileParseResult {
    pub(super) fatal_error: Option<String>,
    pub(super) rows: Vec<CsvProfileRow>,
    pub(super) errors: Vec<CsvProfileParseError>,
}

pub(super) fn parse_csv_lines(csv_text: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let text = csv_text.strip_prefix('\u{FEFF}').unwrap_or(csv_text);
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    current_field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
            } else {
                current_field.push(ch);
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_quotes = true;
        } else if ch == ',' {
            current_row.push(current_field.trim().to_string());
            current_field.clear();
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && i + 1 < chars.len() && chars[i + 1] == '\n' {
                i += 1;
            }
            current_row.push(current_field.trim().to_string());
            current_field.clear();
            if current_row.iter().any(|cell| !cell.is_empty()) {
                rows.push(std::mem::take(&mut current_row));
            } else {
                current_row.clear();
            }
        } else {
            current_field.push(ch);
        }
        i += 1;
    }

    current_row.push(current_field.trim().to_string());
    if current_row.iter().any(|cell| !cell.is_empty()) {
        rows.push(current_row);
    }
    rows
}

pub(super) fn normalize_csv_header(header: &str) -> String {
    header
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '_' && *ch != '-')
        .collect()
}

pub(super) fn parse_user_profile_import_csv(csv_text: &str) -> CsvProfileParseResult {
    let raw_rows = parse_csv_lines(csv_text);
    if raw_rows.is_empty() {
        return CsvProfileParseResult {
            fatal_error: Some(
                "CSV is empty. Add a header row with at least an email column.".to_string(),
            ),
            rows: Vec::new(),
            errors: Vec::new(),
        };
    }

    let header_row: Vec<String> = raw_rows[0]
        .iter()
        .map(|h| normalize_csv_header(h))
        .collect();
    let find_col = |aliases: &[&str]| -> Option<usize> {
        header_row
            .iter()
            .position(|h| aliases.contains(&h.as_str()))
    };

    let Some(email_idx) = find_col(&["email", "emailaddress"]) else {
        return CsvProfileParseResult {
            fatal_error: Some(
                "Missing required \"email\" column in header row. Expected columns: email, name, phone, timezone, language."
                    .to_string(),
            ),
            rows: Vec::new(),
            errors: Vec::new(),
        };
    };

    let name_idx = find_col(&["name", "fullname"]);
    let first_name_idx = find_col(&["firstname", "givenname"]);
    let last_name_idx = find_col(&["lastname", "familyname", "surname"]);
    let phone_idx = find_col(&[
        "phone",
        "phonenumber",
        "companyphonenumber",
        "workphone",
        "mobile",
        "mobilephone",
    ]);
    let timezone_idx = find_col(&["timezone", "tz"]);
    let language_idx = find_col(&["language", "locale"]);

    let data_count = raw_rows.len().saturating_sub(1);
    if data_count > MAX_BULK_USER_PROFILE_ROWS {
        return CsvProfileParseResult {
            fatal_error: Some(format!(
                "CSV has {data_count} rows. Upload at most {MAX_BULK_USER_PROFILE_ROWS} rows at a time."
            )),
            rows: Vec::new(),
            errors: Vec::new(),
        };
    }

    let cell = |cells: &[String], idx: Option<usize>| -> Option<String> {
        idx.and_then(|i| cells.get(i))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    let mut rows = Vec::new();
    let mut errors = Vec::new();
    for (offset, cells) in raw_rows.iter().skip(1).enumerate() {
        let row_number = offset + 2;
        let email = cells
            .get(email_idx)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if email.is_empty() {
            errors.push(CsvProfileParseError {
                row_number,
                email: String::new(),
                message: "Missing email address.".to_string(),
            });
            continue;
        }
        let mut name = cell(cells, name_idx);
        if name.is_none() && (first_name_idx.is_some() || last_name_idx.is_some()) {
            let parts: Vec<String> = [cell(cells, first_name_idx), cell(cells, last_name_idx)]
                .into_iter()
                .flatten()
                .collect();
            let combined = parts.join(" ");
            if !combined.trim().is_empty() {
                name = Some(combined.trim().to_string());
            }
        }
        rows.push(CsvProfileRow {
            row_number,
            email,
            name,
            phone: cell(cells, phone_idx),
            timezone: cell(cells, timezone_idx),
            language: cell(cells, language_idx),
        });
    }

    CsvProfileParseResult {
        fatal_error: None,
        rows,
        errors,
    }
}

pub(super) async fn bulk_update_profiles(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    assert_credential_can_write(&props)?;

    let csv_text = payload.get("csvText").and_then(Value::as_str).unwrap_or("");
    let create_missing_users = payload
        .get("createMissingUsers")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let parsed = parse_user_profile_import_csv(csv_text);
    if let Some(fatal) = parsed.fatal_error {
        return Err(DomainError::BadData(fatal));
    }

    let mut outcome = BulkProfileImportOutcome {
        failed: parsed
            .errors
            .into_iter()
            .map(|e| {
                json!({
                    "rowNumber": e.row_number,
                    "email": e.email,
                    "error": e.message,
                })
            })
            .collect(),
        updated_count: 0,
        created_count: 0,
        skipped_count: 0,
    };
    let actor_uid = props
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let actor_description = describe_bulk_actor(&state, props.user_id.as_deref()).await;

    for mut row in parsed.rows {
        if !is_valid_import_email(&row.email) {
            outcome.push_error(&row, "Invalid email address.".to_string());
            continue;
        }
        match row.phone.as_deref().map(phone).transpose() {
            Ok(number) => row.phone = number,
            Err(refusal) => {
                outcome.push_error(&row, refusal);
                continue;
            }
        }
        if let Some(ref tz) = row.timezone {
            if Tz::from_str(tz.trim()).is_err() {
                outcome.push_error(
                    &row,
                    format!(
                        "Unsupported timezone \"{tz}\". Use an IANA timezone such as \"America/New_York\" or \"UTC\"."
                    ),
                );
                continue;
            }
        }
        let normalized_language = if let Some(ref lang) = row.language {
            match normalize_user_language_to_store(lang) {
                Some(code) => Some(code),
                None => {
                    outcome.push_error(&row, unsupported_user_language_message().to_string());
                    continue;
                }
            }
        } else {
            None
        };

        let email_lower = row.email.trim().to_ascii_lowercase();
        if let Some(pool) = state.store.pg_pool() {
            apply_bulk_profile_row_pg(
                &state,
                pool,
                &row,
                &email_lower,
                normalized_language.as_deref(),
                create_missing_users,
                actor_uid,
                &actor_description,
                &mut outcome,
            )
            .await?;
        } else {
            apply_bulk_profile_row_store(
                &state,
                &row,
                &email_lower,
                normalized_language.as_deref(),
                create_missing_users,
                props.user_id.as_deref(),
                &actor_description,
                &mut outcome,
            )
            .await?;
        }
    }

    Ok(no_cache_json(json!({
        "updatedCount": outcome.updated_count,
        "createdCount": outcome.created_count,
        "skippedCount": outcome.skipped_count,
        "failed": outcome.failed,
    })))
}

struct BulkProfileImportOutcome {
    updated_count: usize,
    created_count: usize,
    skipped_count: usize,
    failed: Vec<Value>,
}

impl BulkProfileImportOutcome {
    fn push_error(&mut self, row: &CsvProfileRow, error: String) {
        self.failed.push(json!({
            "rowNumber": row.row_number,
            "email": row.email,
            "error": error,
        }));
    }
}

/// Refuses a row with a text longer than an account takes: this import writes with SQL of its own.
fn check_profile_lengths(texts: [(&str, Option<&str>); 4]) -> Result<(), DbError> {
    texts
        .into_iter()
        .filter_map(|(column, text)| Some((column, text?)))
        .try_for_each(|(column, text)| check_text_length("User", column, text))
}

#[allow(clippy::too_many_arguments)]
async fn apply_bulk_profile_row_pg(
    state: &CoreDomainState,
    pool: &sqlx::PgPool,
    row: &CsvProfileRow,
    email_lower: &str,
    normalized_language: Option<&str>,
    create_missing_users: bool,
    actor_uid: Option<Uuid>,
    actor_description: &str,
    outcome: &mut BulkProfileImportOutcome,
) -> Result<(), DomainError> {
    let existing = sqlx::query(
        r#"SELECT "_id", "name", "companyPhoneNumber", "timezone", "language"
           FROM "User"
           WHERE lower("email") = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(email_lower)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    if let Some(existing_row) = existing {
        let existing_id: Uuid = existing_row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let cur_name: String = existing_row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cur_phone: String = existing_row
            .try_get::<Option<String>, _>("companyPhoneNumber")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cur_tz: String = existing_row
            .try_get::<Option<String>, _>("timezone")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cur_lang: String = existing_row
            .try_get::<Option<String>, _>("language")
            .ok()
            .flatten()
            .unwrap_or_default();

        let new_name = row.name.as_deref().filter(|n| *n != cur_name.as_str());
        let new_phone = row.phone.as_deref().filter(|p| *p != cur_phone.as_str());
        let new_tz = row.timezone.as_deref().filter(|t| *t != cur_tz.as_str());
        let new_lang = normalized_language.filter(|l| *l != cur_lang.as_str());

        let mut changed_fields: Vec<&'static str> = Vec::new();
        if new_name.is_some() {
            changed_fields.push("Name");
        }
        if new_phone.is_some() {
            changed_fields.push("Phone Number");
        }
        if new_tz.is_some() {
            changed_fields.push("Timezone");
        }
        if new_lang.is_some() {
            changed_fields.push("Language");
        }
        if changed_fields.is_empty() {
            outcome.skipped_count += 1;
            return Ok(());
        }
        if let Err(refusal) = check_profile_lengths([
            ("name", new_name),
            ("companyPhoneNumber", new_phone),
            ("timezone", new_tz),
            ("language", new_lang),
        ]) {
            outcome.push_error(row, refusal.to_string());
            return Ok(());
        }

        let res = sqlx::query(
            r#"UPDATE "User"
               SET "name" = COALESCE($2, "name"),
                   "companyPhoneNumber" = COALESCE($3, "companyPhoneNumber"),
                   "isCompanyPhoneNumberAddedByAdmin" = CASE WHEN $3 IS NOT NULL THEN true ELSE "isCompanyPhoneNumberAddedByAdmin" END,
                   "timezone" = COALESCE($4, "timezone"),
                   "language" = COALESCE($5, "language"),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(existing_id)
        .bind(new_name)
        .bind(new_phone)
        .bind(new_tz)
        .bind(new_lang)
        .execute(pool)
        .await;
        match res {
            Ok(_) => {
                outcome.updated_count += 1;
                let is_self = actor_uid.is_some_and(|a| a == existing_id);
                if !is_self {
                    send_bulk_profile_updated_email(
                        state,
                        Some(pool),
                        email_lower,
                        actor_description,
                        &changed_fields,
                    )
                    .await;
                }
            }
            Err(err) => outcome.push_error(row, err.to_string()),
        }
        return Ok(());
    }

    if !create_missing_users {
        outcome.skipped_count += 1;
        return Ok(());
    }
    if let Err(err) = state
        .seat_limit_checker
        .assert_seat_available_for_new_user()
        .await
    {
        outcome.push_error(row, err.to_string());
        return Ok(());
    }
    if let Err(refusal) = check_profile_lengths([
        ("name", row.name.as_deref()),
        ("companyPhoneNumber", row.phone.as_deref()),
        ("timezone", row.timezone.as_deref()),
        ("language", normalized_language),
    ]) {
        outcome.push_error(row, refusal.to_string());
        return Ok(());
    }
    let new_id = Uuid::new_v4();
    let slug = Slug::get_slug(email_lower, Some(100));
    let res = sqlx::query(
        r#"INSERT INTO "User" (
               "_id", "email", "slug", "name", "companyPhoneNumber",
               "isCompanyPhoneNumberAddedByAdmin", "timezone", "language",
               "isEmailVerified", "isBlocked", "isMasterAdmin",
               "enableTwoFactorAuth", "isPasswordGenerated",
               "createdByUserId", "version", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4, $5, $6, $7, $8,
               false, false, false, false, false,
               $9, 1, now(), now()
           )"#,
    )
    .bind(new_id)
    .bind(email_lower)
    .bind(slug)
    .bind(row.name.as_deref())
    .bind(row.phone.as_deref())
    .bind(row.phone.is_some())
    .bind(row.timezone.as_deref())
    .bind(normalized_language)
    .bind(actor_uid)
    .execute(pool)
    .await;
    match res {
        Ok(_) => {
            outcome.created_count += 1;
            state.config.operator_slack.notify_user_created(
                &UserCreatedNotice {
                    email: Some(email_lower.to_string()),
                    name: row.name.clone(),
                    company_phone_number: row.phone.clone(),
                    ..UserCreatedNotice::default()
                },
                Some(&new_id.to_string()),
            );
        }
        Err(err) => outcome.push_error(row, err.to_string()),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn apply_bulk_profile_row_store(
    state: &CoreDomainState,
    row: &CsvProfileRow,
    email_lower: &str,
    normalized_language: Option<&str>,
    create_missing_users: bool,
    actor_user_id: Option<&str>,
    actor_description: &str,
    outcome: &mut BulkProfileImportOutcome,
) -> Result<(), DomainError> {
    if let Some(mut user) = state.store.find_user_by_email(email_lower).await? {
        let mut changed_fields: Vec<&'static str> = Vec::new();
        if let Some(ref name) = row.name {
            if name != &user.name {
                user.name = name.clone();
                changed_fields.push("Name");
            }
        }
        if row.phone.is_some() {
            changed_fields.push("Phone Number");
        }
        if let Some(ref tz) = row.timezone {
            if user.timezone.as_deref() != Some(tz.as_str()) {
                user.timezone = Some(tz.clone());
                changed_fields.push("Timezone");
            }
        }
        if normalized_language.is_some() {
            changed_fields.push("Language");
        }
        if changed_fields.is_empty() {
            outcome.skipped_count += 1;
            return Ok(());
        }
        let target_id = user.id.clone();
        state.store.upsert_user(user).await?;
        outcome.updated_count += 1;
        let is_self = actor_user_id.is_some_and(|a| a.trim().eq_ignore_ascii_case(&target_id));
        if !is_self {
            send_bulk_profile_updated_email(
                state,
                None,
                email_lower,
                actor_description,
                &changed_fields,
            )
            .await;
        }
        return Ok(());
    }
    if !create_missing_users {
        outcome.skipped_count += 1;
        return Ok(());
    }
    if let Err(err) = state
        .seat_limit_checker
        .assert_seat_available_for_new_user()
        .await
    {
        outcome.push_error(row, err.to_string());
        return Ok(());
    }
    let mut created = UserRecord::new(
        Uuid::new_v4().to_string(),
        email_lower,
        row.name.as_deref().unwrap_or(""),
    );
    created.timezone = row.timezone.clone();
    state.store.upsert_user(created).await?;
    outcome.created_count += 1;
    Ok(())
}

async fn describe_bulk_actor(state: &CoreDomainState, actor_user_id: Option<&str>) -> String {
    let Some(actor_id) = actor_user_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return "An administrator".to_string();
    };
    match state.store.get_user(actor_id).await {
        Ok(Some(actor)) => {
            let name = actor.name.trim();
            let name = if name.is_empty() {
                "An administrator"
            } else {
                name
            };
            let email = actor.email.trim();
            let email = if email.is_empty() { actor_id } else { email };
            format!("{name} ({email})")
        }
        _ => format!("An administrator ({actor_id})"),
    }
}

async fn send_bulk_profile_updated_email(
    state: &CoreDomainState,
    pool: Option<&sqlx::PgPool>,
    target_email: &str,
    actor_description: &str,
    changed_fields: &[&str],
) {
    if target_email.trim().is_empty() || changed_fields.is_empty() {
        return;
    }
    let home = public_base_url_of(state);
    let mail = match &state.mail {
        Some(mail) => Arc::clone(mail),
        None => {
            let Some(pool) = pool else {
                return;
            };
            let env = EnvSource::from_process_env().unwrap_or_default();
            build_live_mail_service(state, pool, &env, state.config.billing_enabled, &home)
        }
    };
    let (subject, message) =
        admin_profile_updated_email_content(actor_description, changed_fields, &home);
    let vars = Map::from_iter([
        ("homeURL".to_string(), json!(home)),
        ("homeUrl".to_string(), json!(home)),
        ("productName".to_string(), json!(PRODUCT_NAME)),
        ("subject".to_string(), json!(subject)),
        ("message".to_string(), json!(message)),
    ]);
    let outgoing = OutgoingEmail {
        to_email: target_email.to_string(),
        envelope: EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            ..EmailEnvelope::default()
        },
        ..OutgoingEmail::default()
    };
    if let Err(error) = mail.send(&outgoing, &EmailSendOptions::default()).await {
        tracing::warn!(%error, "Failed to send admin bulk profile updated email");
    }
}

/// The picture of a person with none (`Common/UI/Images/users/blank-profile.svg`), and of one
/// whoever asks does not know.
pub(super) const BLANK_PROFILE_PICTURE: &str = r##"<?xml version='1.0' encoding='utf-8'?>
<svg xmlns="http://www.w3.org/2000/svg" width="401px" height="401px" enable-background="new 312.809 0 401 401" version="1.1" viewBox="312.809 0 401 401">
<g transform="matrix(1.223 0 0 1.223 -467.5 -843.44)">
	<rect x="601.45" y="653.07" width="401" height="401" fill="#E4E6E7"/>
	<path d="m802.38 908.08c-84.515 0-153.52 48.185-157.38 108.62h314.79c-3.87-60.44-72.9-108.62-157.41-108.62z" fill="#AEB4B7"/>
	<path d="m881.37 818.86c0 46.746-35.106 84.641-78.41 84.641s-78.41-37.895-78.41-84.641 35.106-84.641 78.41-84.641c43.31 0 78.41 37.9 78.41 84.64z" fill="#AEB4B7"/>
</g>
</svg>"##;

/// `GET /user/profile-picture/{userId}`: the person's picture to those who know them, and the
/// blank picture to everybody else. Kept by no cache: whoever is let in changes.
pub(super) async fn profile_picture(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(user_id): Path<String>,
) -> Response {
    let picture = match Uuid::parse_str(user_id.trim()) {
        Ok(person) => seen_profile_picture(&state, &headers, &person.to_string())
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "A profile picture could not be read; the blank one is shown.");
                None
            }),
        Err(_) => None,
    };
    let mut response = match picture {
        Some(picture) => build_file_response(&picture, false, false, &headers),
        None => (
            [(header::CONTENT_TYPE, "image/svg+xml")],
            BLANK_PROFILE_PICTURE,
        )
            .into_response(),
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    response
}

/// The picture `person` uploaded, when whoever asks may see it
/// (`PendingInviteeProfiles.maySeePicture`): the person themselves, a master admin, and the
/// people of a project they have joined - never a project that has only invited them, nor
/// somebody who only holds their id.
pub(super) async fn seen_profile_picture(
    state: &CoreDomainState,
    headers: &HeaderMap,
    person: &str,
) -> Result<Option<StoredFileRecord>, DomainError> {
    let Ok(reader) = authenticate(state, headers, HashMap::new(), HashMap::new(), None).await
    else {
        return Ok(None);
    };
    let Ok(reader_id) = assert_authenticated_user(&reader) else {
        return Ok(None);
    };
    if !reader.is_master_admin && !reader_id.eq_ignore_ascii_case(person) {
        let joined: HashSet<String> = state
            .store
            .list_team_members_for_user(person)
            .await?
            .into_iter()
            .filter(|membership| membership.has_accepted_invitation)
            .map(|membership| membership.project_id.to_ascii_lowercase())
            .collect();
        let shares_a_project = !joined.is_empty()
            && state
                .store
                .list_team_members_for_user(&reader_id)
                .await?
                .iter()
                .any(|membership| joined.contains(&membership.project_id.to_ascii_lowercase()));
        if !shares_a_project {
            return Ok(None);
        }
    }
    let Some(user) = state.store.get_user(person).await? else {
        return Ok(None);
    };
    let mime_type = user
        .profile_picture_mime
        .unwrap_or_else(|| "image/png".to_string());
    Ok(user.profile_picture_bytes.map(|bytes| StoredFileRecord {
        id: String::new(),
        project_id: None,
        uploader_user_id: Some(person.to_string()),
        image_access_token: None,
        is_public: false,
        is_icon: false,
        name: "profile-picture".to_string(),
        mime_type,
        bytes,
        readable_record_project_ids: Vec::new(),
    }))
}

pub(super) fn parse_non_negative_query_usize(
    qp: &HashMap<String, String>,
    key: &str,
    fallback: usize,
) -> usize {
    qp.get(key)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(fallback)
}

pub(super) struct GroupedUserProject {
    pub(super) project_id: String,
    pub(super) project_name: String,
    pub(super) project_slug: Option<String>,
    pub(super) teams: Vec<(String, String)>,
    pub(super) team_ids_seen: HashSet<String>,
    pub(super) team_member_ids: Vec<String>,
    pub(super) has_accepted_invitation: bool,
    pub(super) pending_team_count: usize,
    pub(super) joined_at: Option<DateTime<Utc>>,
}

pub(super) async fn admin_user_projects(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let skip = parse_non_negative_query_usize(&qp, "skip", 0);
    let limit = parse_non_negative_query_usize(&qp, "limit", USER_PROJECTS_DEFAULT_LIMIT);
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    // A read Node opens to the master API key as well (UserAPI).
    assert_master_admin_or_master_api_key(&props)?;

    let mut groups: HashMap<String, GroupedUserProject> = HashMap::new();
    if let Some(pool) = state.store.pg_pool() {
        let uid_uuid = Uuid::parse_str(&target_uid)
            .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?;
        let rows = sqlx::query(
            r#"SELECT tm."_id" AS "tmId",
                      tm."projectId",
                      tm."teamId",
                      tm."hasAcceptedInvitation",
                      tm."createdAt",
                      p."name" AS "projectName",
                      p."slug" AS "projectSlug",
                      t."name" AS "teamName"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
               LEFT JOIN "Team" t ON t."_id" = tm."teamId" AND t."deletedAt" IS NULL
               WHERE tm."userId" = $1 AND tm."deletedAt" IS NULL"#,
        )
        .bind(uid_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        for row in rows {
            let tm_id: Uuid = row
                .try_get("tmId")
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            let project_id: Uuid = row
                .try_get("projectId")
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            let team_id: Option<Uuid> = row.try_get("teamId").ok().flatten();
            let accepted = row
                .try_get::<Option<bool>, _>("hasAcceptedInvitation")
                .ok()
                .flatten()
                .unwrap_or(false);
            let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
            let project_name: String = row
                .try_get::<Option<String>, _>("projectName")
                .ok()
                .flatten()
                .unwrap_or_default();
            let project_slug: Option<String> = row.try_get("projectSlug").ok().flatten();
            let team_name: Option<String> = row.try_get("teamName").ok().flatten();

            let pid_str = project_id.to_string();
            let entry = groups
                .entry(pid_str.to_ascii_lowercase())
                .or_insert_with(|| GroupedUserProject {
                    project_id: pid_str.clone(),
                    project_name: project_name.clone(),
                    project_slug: project_slug.clone(),
                    teams: Vec::new(),
                    team_ids_seen: HashSet::new(),
                    team_member_ids: Vec::new(),
                    has_accepted_invitation: false,
                    pending_team_count: 0,
                    joined_at: None,
                });
            if accepted {
                entry.has_accepted_invitation = true;
            } else {
                entry.pending_team_count += 1;
            }
            entry.team_member_ids.push(tm_id.to_string());
            if let Some(ts) = created_at {
                if entry.joined_at.is_none_or(|cur| ts < cur) {
                    entry.joined_at = Some(ts);
                }
            }
            if let Some(tid) = team_id {
                let tid_str = tid.to_string();
                if entry.team_ids_seen.insert(tid_str.to_ascii_lowercase()) {
                    entry.teams.push((tid_str, team_name.unwrap_or_default()));
                }
            }
        }
    } else {
        let memberships = state.store.list_team_members_for_user(&target_uid).await?;
        for m in memberships {
            let pid_lower = m.project_id.to_ascii_lowercase();
            let Some(project) = state.store.get_project(&m.project_id).await? else {
                continue;
            };
            if project.is_deleted {
                continue;
            }
            let teams_in_project = state.store.list_teams_in_project(&project.id).await?;
            let team_name = teams_in_project
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(&m.team_id))
                .map(|t| t.name.clone());
            let entry = groups
                .entry(pid_lower)
                .or_insert_with(|| GroupedUserProject {
                    project_id: project.id.clone(),
                    project_name: project.name.clone(),
                    project_slug: None,
                    teams: Vec::new(),
                    team_ids_seen: HashSet::new(),
                    team_member_ids: Vec::new(),
                    has_accepted_invitation: false,
                    pending_team_count: 0,
                    joined_at: None,
                });
            if m.has_accepted_invitation {
                entry.has_accepted_invitation = true;
            } else {
                entry.pending_team_count += 1;
            }
            entry.team_member_ids.push(m.id.clone());
            if !m.team_id.is_empty() && entry.team_ids_seen.insert(m.team_id.to_ascii_lowercase()) {
                if let Some(tname) = team_name {
                    entry.teams.push((m.team_id.clone(), tname));
                }
            }
        }
    }

    let mut sorted_groups: Vec<GroupedUserProject> = groups.into_values().collect();
    for g in &mut sorted_groups {
        g.teams.sort_by_key(|a| a.1.to_ascii_lowercase());
        g.team_member_ids.sort();
    }
    sorted_groups.sort_by(|a, b| {
        let ka = if a.project_name.trim().is_empty() {
            a.project_id.to_ascii_lowercase()
        } else {
            a.project_name.to_ascii_lowercase()
        };
        let kb = if b.project_name.trim().is_empty() {
            b.project_id.to_ascii_lowercase()
        } else {
            b.project_name.to_ascii_lowercase()
        };
        match (ka.is_empty(), kb.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => ka.cmp(&kb),
        }
    });

    let total = sorted_groups.len();
    let page: Vec<Value> = sorted_groups
        .into_iter()
        .skip(skip)
        .take(limit)
        .map(|g| {
            let row_id = g
                .team_member_ids
                .first()
                .cloned()
                .unwrap_or_else(|| g.project_id.clone());
            let mut project_obj = Map::new();
            project_obj.insert("_id".to_string(), json!(g.project_id));
            project_obj.insert("name".to_string(), json!(g.project_name));
            if let Some(slug) = g.project_slug {
                project_obj.insert("slug".to_string(), json!(slug));
            }
            let teams_json: Vec<Value> = g
                .teams
                .iter()
                .map(|(tid, tname)| {
                    json!({
                        "_id": tid,
                        "name": tname,
                    })
                })
                .collect();
            let mut row = Map::new();
            row.insert("_id".to_string(), json!(row_id));
            row.insert("userId".to_string(), json!(target_uid));
            row.insert("projectId".to_string(), json!(g.project_id));
            row.insert(
                "hasAcceptedInvitation".to_string(),
                json!(g.has_accepted_invitation),
            );
            if let Some(ts) = g.joined_at {
                row.insert(
                    "createdAt".to_string(),
                    json!(ts.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            row.insert("project".to_string(), Value::Object(project_obj));
            row.insert("teamCount".to_string(), json!(teams_json.len()));
            row.insert("teams".to_string(), Value::Array(teams_json));
            row.insert("pendingTeamCount".to_string(), json!(g.pending_team_count));
            row.insert("teamMemberIds".to_string(), json!(g.team_member_ids));
            Value::Object(row)
        })
        .collect();

    Ok(Json(json!({
        "data": page,
        "count": total,
        "skip": skip,
        "limit": limit,
    })))
}

pub(super) async fn admin_remove_user_from_project(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    // Pass `None` as the body so `projectId` in the JSON payload is never treated as a
    // tenant header (a master admin acting from Admin Dashboard is not a member of the target
    // project and must not be blocked by that project's SSO requirement, #14498).
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let project_id_raw = payload
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("projectId is required.".to_string()))?;
    let project_id = validate_uuid(project_id_raw)?.to_string();
    let removed =
        remove_user_memberships_in_project(&state, &project_id, &target_uid, props.is_root).await?;
    Ok(Json(json!({
        "numberOfMembershipsDeleted": removed,
    })))
}

pub(super) async fn admin_authentication_status(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let user = require_user(&state, &target_uid).await?;
    let has_password =
        user.password_hash.as_deref().is_some_and(|h| !h.is_empty()) && !user.is_password_generated;
    let two_factor_required = is_two_factor_required_for(&state, &user).await?;
    let verified_count = verified_two_factor_method_count(&user);
    let two_factor_status = two_factor_auth_status_str(two_factor_required, verified_count);
    let has_pending_reset = user
        .reset_password_token_hash
        .as_deref()
        .is_some_and(|h| !h.is_empty())
        && user
            .reset_password_expires_at_ms
            .is_some_and(|exp| exp > state.now_ms());
    let sign_in_managed_by: Option<&'static str> = if user.is_master_admin {
        None
    } else if state.store.get_global_config().await?.require_sso_for_login {
        Some("Server")
    } else if sso_manages_sign_in_of(&state, &user).await? {
        Some("Projects")
    } else {
        None
    };
    Ok(no_cache_json(json!({
        "hasPassword": has_password,
        "isEmailVerified": user.is_email_verified,
        "isTwoFactorAuthEnabled": user.enable_two_factor_auth,
        "twoFactorAuthStatus": two_factor_status,
        "verifiedTwoFactorAuthMethodCount": verified_count,
        "unusedTwoFactorBackupCodeCount": user.backup_code_hashes.len(),
        "hasPendingPasswordResetLink": has_pending_reset,
        "isMasterAdmin": user.is_master_admin,
        "signInManagedBy": sign_in_managed_by,
    })))
}

pub(super) async fn admin_set_password(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let password = payload
        .get("password")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("Password is required".to_string()))?;
    reauthentication::assert_session_confirmed(&state, &props).await?;
    // Before the user is looked up: a weak password is refused for anybody.
    if let Some(refusal) = password_validation_error(password) {
        return Err(DomainError::BadData(refusal.to_string()));
    }
    let mut user = require_user(&state, &target_uid).await?;
    let salt = generate_password_salt();
    let hashed = hash_password(password, &salt, &state.config.encryption_secret)?;
    user.password_salt = Some(salt);
    user.password_hash = Some(hashed);
    user.is_password_generated = false;
    user.has_local_sign_in = true;
    user.reset_password_token_hash = None;
    user.reset_password_expires_at_ms = None;
    user.magic_link_token_hash = None;
    user.magic_link_expires_at_ms = None;
    let user_email = user.email.clone();
    state.store.upsert_user(user).await?;
    state
        .store
        .revoke_all_user_sessions(&target_uid, "Password changed")
        .await?;
    if !user_email.trim().is_empty() {
        if let Some(pool) = state.store.pg_pool() {
            let env = EnvSource::from_process_env().unwrap_or_default();
            let home = public_base_url_of(&state);
            let mail =
                build_live_mail_service(&state, pool, &env, state.config.billing_enabled, &home);
            let _ = send_account_security_email(
                &mail,
                "PasswordChanged.hbs",
                "Your password has been changed",
                &AccountSecurityEmail {
                    to_email: &user_email,
                    home_url: &home,
                    action_url: None,
                    new_email: None,
                    old_email: None,
                    remaining_codes: None,
                },
            )
            .await;
        }
    }
    Ok(Json(json!({})))
}

/// A master admin emails somebody a link to choose their own password
/// (Node's `UserService.sendPasswordResetLink`, #13890): checks that email is
/// configured before minting a token, sends fallibly via `AccountMailer::try_send`,
/// and rolls back the stored reset token if delivery fails.
pub(super) async fn admin_send_password_reset_link(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let mut user = require_user(&state, &target_uid).await?;
    if user.email.trim().is_empty() {
        return Err(DomainError::BadData(
            "This user has no email address, so a password link cannot be sent to them."
                .to_string(),
        ));
    }
    let has_password = user
        .password_hash
        .as_deref()
        .is_some_and(|hash| !hash.is_empty());
    let not_configured_message = if has_password {
        PASSWORD_RESET_LINK_CANNOT_BE_EMAILED_MESSAGE
    } else {
        SET_PASSWORD_LINK_CANNOT_BE_EMAILED_MESSAGE
    };
    let mailer_configured = state.account_mailer.is_email_configured().await;
    let known_not_set_up = match mailer_configured {
        Some(false) => true,
        Some(true) => false,
        None => state
            .store
            .get_global_config()
            .await
            .ok()
            .is_some_and(|cfg| cfg.email_set_up_problem.is_some()),
    };
    if known_not_set_up {
        return Err(DomainError::BadData(not_configured_message.to_string()));
    }
    let (kind, mail_kind, subject) = if has_password {
        (
            PasswordLink::ResetPassword,
            AccountMailKind::ForgotPassword,
            format!("Password Reset Request for {PRODUCT_NAME}"),
        )
    } else {
        (
            PasswordLink::SetFirstPassword,
            AccountMailKind::SetPassword,
            format!("Set Your Password for {PRODUCT_NAME}"),
        )
    };
    let prev_reset_hash = user.reset_password_token_hash.clone();
    let prev_reset_expires = user.reset_password_expires_at_ms;
    let link = mint_password_link(&state, &mut user, kind);
    state.store.upsert_user(user.clone()).await?;
    if let Err(mail_err) = state
        .account_mailer
        .try_send(AccountMail {
            kind: mail_kind,
            to: user.email.clone(),
            subject,
            link: Some(link),
        })
        .await
    {
        // Best-effort rollback so no dangling reset token remains after delivery failure.
        user.reset_password_token_hash = prev_reset_hash;
        user.reset_password_expires_at_ms = prev_reset_expires;
        if let Err(rollback_err) = state.store.upsert_user(user).await {
            tracing::warn!(
                error = %rollback_err,
                user_id = %target_uid,
                "Failed to roll back password reset token after email delivery failure"
            );
        }
        let message = match mail_err {
            AccountMailError::NotConfigured => not_configured_message.to_string(),
            AccountMailError::DeliveryFailed(reason) => {
                if has_password {
                    format!("The password reset email was not sent. {reason}")
                } else {
                    format!("The email with a link to set their password was not sent. {reason}")
                }
            }
        };
        return Err(DomainError::BadData(message));
    }
    Ok(Json(json!({ "email": user.email })))
}

pub(super) async fn admin_set_password_link(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // The link signs its holder in to the account: theirs to confirm.
    reauthentication::assert_session_confirmed(&state, &props).await?;
    let mut user = require_user(&state, &target_uid).await?;
    if user
        .password_hash
        .as_deref()
        .is_some_and(|hash| !hash.is_empty())
    {
        return Err(DomainError::BadData(
            SET_PASSWORD_LINK_HAS_PASSWORD_MESSAGE.to_string(),
        ));
    }
    if user.email.trim().is_empty() {
        return Err(DomainError::BadData(
            "This user has no email address, so a password link cannot be made for them."
                .to_string(),
        ));
    }
    let link = mint_password_link(&state, &mut user, PasswordLink::SetFirstPassword);
    state.store.upsert_user(user.clone()).await?;
    Ok(no_store_json(
        StatusCode::OK,
        json!({ "link": link, "email": user.email }),
    ))
}

/// What a password link lets its holder do.
#[derive(Debug, Clone, Copy)]
pub(super) enum PasswordLink {
    /// Set the first password of an account with none (`/set-password`).
    SetFirstPassword,
    /// Choose a new password (`/reset-password`), as `/forgot-password`'s.
    ResetPassword,
}

/// Mints the link a password link carries (Node's
/// `UserService.mintPasswordLink`): a fresh random token, of which `user`
/// keeps only the hash and when it stops working - as the accounts' reset
/// page reads them - on this server's own address, its configured protocol
/// and host.
pub(super) fn mint_password_link(
    state: &CoreDomainState,
    user: &mut UserRecord,
    kind: PasswordLink,
) -> String {
    let token = generate_random_secret_uuid();
    let (route, days) = match kind {
        PasswordLink::SetFirstPassword => ("set-password", SET_PASSWORD_LINK_EXPIRY_DAYS),
        PasswordLink::ResetPassword => ("reset-password", RESET_PASSWORD_LINK_EXPIRY_DAYS),
    };
    user.reset_password_token_hash = Some(hash_link_token(&token, &state.config.encryption_secret));
    user.reset_password_expires_at_ms = Some(state.now_ms() + days * 24 * 60 * 60 * 1000);
    format!(
        "{}{}/accounts/{route}/{token}",
        state.config.http_protocol.as_prefix(),
        state.config.host
    )
}

pub(super) async fn admin_set_two_factor_auth_required(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let required = payload
        .get("isRequired")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            DomainError::BadData("isRequired is required and must be a boolean.".to_string())
        })?;
    // Taking a step out of somebody's sign-in waits for a confirmation;
    // requiring one does not.
    if !required {
        reauthentication::assert_session_confirmed(&state, &props).await?;
    }
    let mut user = require_user(&state, &target_uid).await?;
    let stays_required = TwoFactorRequirementAccount {
        enable_two_factor_auth: false,
        ..two_factor_account(&user)
    };
    if !required && two_factor_is_required_of(&state, stays_required).await? {
        return Err(DomainError::BadData(
            MASTER_ADMIN_TWO_FACTOR_STAYS_REQUIRED_MESSAGE.to_string(),
        ));
    }
    user.enable_two_factor_auth = required;
    state.store.upsert_user(user).await?;
    if required {
        state
            .store
            .revoke_all_user_sessions(&target_uid, "Two factor auth required by admin")
            .await?;
    }
    Ok(Json(json!({})))
}

pub(super) async fn admin_reset_two_factor_auth(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    reauthentication::assert_session_confirmed(&state, &props).await?;
    let mut user = require_user(&state, &target_uid).await?;
    // Node leaves `enableTwoFactorAuth` unchanged while deleting all 2FA credentials.
    user.totp_authenticators.clear();
    user.backup_code_hashes.clear();
    user.backup_codes_total_count = 0;
    user.backup_codes_generated_at_ms = None;
    user.webauthn_credentials.clear();
    state.store.upsert_user(user).await?;
    state
        .store
        .revoke_all_user_sessions(&target_uid, "Two factor auth reset by admin")
        .await?;
    clear_two_factor_wrong_codes(&state, &target_uid).await;
    Ok(Json(json!({})))
}

pub(super) async fn admin_clear_local_sign_in(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let confirmation = payload.get("isMasterAdminConfirmed");
    if confirmation.is_some_and(|value| !value.is_boolean()) {
        return Err(DomainError::BadData(
            CLEAR_LOCAL_SIGN_IN_CONFIRMATION_NOT_BOOLEAN_MESSAGE.to_string(),
        ));
    }
    let is_master_admin_confirmed = confirmation.and_then(Value::as_bool).unwrap_or(false);
    reauthentication::assert_session_confirmed(&state, &props).await?;
    if props
        .user_id
        .as_deref()
        .is_some_and(|caller| caller.eq_ignore_ascii_case(&target_uid))
    {
        return Err(DomainError::BadData(
            CLEAR_OWN_LOCAL_SIGN_IN_MESSAGE.to_string(),
        ));
    }
    let clearer = sign_in_clearing::Clearer {
        user_id: props.user_id.clone().unwrap_or_default(),
        by: SignInSettingsClearedBy::ServerAdmin,
    };
    let person =
        sign_in_clearing::clear_person(&state, &target_uid, is_master_admin_confirmed, &clearer)
            .await?;
    Ok(Json(json!({
        "cleared": person.cleared.to_json(),
        "sessionsEnded": person.sessions_ended,
    })))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::state::{
        CoreDomainConfig, CoreStore, GlobalConfigState, GlobalConfigStore, InMemoryCoreStore,
        ProjectRecord, TeamMemberRecord, TeamRecord,
    };
    use ou_auth::account_mail::{
        AccountMail, AccountMailError, AccountMailer, AccountSecurityMail,
    };
    use ou_auth::request_origin::RequestOriginEmailVars;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
    use ou_cache::LocalCacheBackend;

    #[test]
    fn profile_admin_csv_import_parser_coverage_push() {
        // Empty CSV
        assert!(parse_user_profile_import_csv("").fatal_error.is_some());
        // Missing email header
        assert!(parse_user_profile_import_csv("name,phone\nAlice,123\n")
            .fatal_error
            .is_some());
        // Too many rows
        let mut big = String::from("email\n");
        for i in 0..=MAX_BULK_USER_PROFILE_ROWS {
            big.push_str(&format!("u{i}@example.com\n"));
        }
        assert!(parse_user_profile_import_csv(&big).fatal_error.is_some());

        // Valid CSV with aliases, missing email row, first+last name join, phone/tz/lang
        let parsed = parse_user_profile_import_csv(
            "email_address,first_name,last_name,work_phone,tz,locale\n\
             alice@example.com,Alice,Smith,+15551112222,UTC,en\n\
             ,Missing,Email,,,\n\
             bob@example.com,Bob,,,,fr\n",
        );
        assert!(parsed.fatal_error.is_none());
        assert_eq!(parsed.rows.len(), 2);
        assert_eq!(parsed.errors.len(), 1);
        assert_eq!(parsed.rows[0].name.as_deref(), Some("Alice Smith"));
        assert_eq!(parsed.rows[1].name.as_deref(), Some("Bob"));
    }

    #[tokio::test]
    async fn profile_admin_routes_and_bulk_import_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Debug)]
        struct StubMailer {
            configured: Option<bool>,
            fail: std::sync::atomic::AtomicBool,
        }
        #[async_trait::async_trait]
        impl AccountMailer for StubMailer {
            async fn send(&self, _mail: AccountMail) {}
            async fn send_asked_from(&self, _mail: AccountMail, _origin: RequestOriginEmailVars) {}
            async fn send_security(&self, _mail: AccountSecurityMail) {}
            async fn is_email_configured(&self) -> Option<bool> {
                self.configured
            }
            async fn try_send(&self, _mail: AccountMail) -> Result<(), AccountMailError> {
                if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(AccountMailError::DeliveryFailed("smtp refused".into()));
                }
                Ok(())
            }
        }

        let store = Arc::new(InMemoryCoreStore::new());
        let auth = Arc::new(InMemoryAuthResolver::new("pa-cov-jwt"));
        let cache = Arc::new(LocalCacheBackend::new(1000));

        let admin_id = Uuid::new_v4().to_string();
        let member_id = Uuid::new_v4().to_string();
        let other_id = Uuid::new_v4().to_string();
        let pid_sso = Uuid::new_v4().to_string();
        let pid_local = Uuid::new_v4().to_string();

        let mut admin_user = UserRecord::new(&admin_id, "admin@example.com", "Master Admin");
        admin_user.is_master_admin = true;
        store.insert_user(admin_user);

        let mut member_user = UserRecord::new(&member_id, "member@example.com", "Member One");
        member_user.profile_picture_bytes = Some(vec![0x89, b'P', b'N', b'G']);
        member_user.profile_picture_mime = Some("image/png".into());
        store.insert_user(member_user);

        let other_user = UserRecord::new(&other_id, "other@example.com", "Other User");
        store.insert_user(other_user);

        let mut proj_sso = ProjectRecord::new(&pid_sso, "SSO Project");
        proj_sso.require_sso_for_login = true;
        proj_sso.manage_sign_in_with_sso = true;
        proj_sso.sso_providers = vec![json!({"name": "Okta", "isEnabled": true})];
        proj_sso.oidc_providers = vec![json!({"name": "Google OIDC", "isEnabled": true})];
        store.insert_project(proj_sso);

        let proj_local = ProjectRecord::new(&pid_local, "Local Project");
        store.insert_project(proj_local);

        store.insert_team(TeamRecord {
            id: Uuid::new_v4().to_string(),
            project_id: pid_sso.clone(),
            name: "Eng".into(),
            should_have_at_least_one_member: false,
        });
        let tm1 = TeamMemberRecord {
            id: Uuid::new_v4().to_string(),
            project_id: pid_sso.clone(),
            team_id: String::new(),
            user_id: Some(member_id.clone()),
            email: "member@example.com".into(),
            name: "Member One".into(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: true,
            invitation_token: String::new(),
        };
        let tm2 = TeamMemberRecord {
            id: Uuid::new_v4().to_string(),
            project_id: pid_local.clone(),
            team_id: String::new(),
            user_id: Some(member_id.clone()),
            email: "member@example.com".into(),
            name: "Member One".into(),
            has_accepted_invitation: false,
            has_signed_up: true,
            invitation_email_sent: true,
            invitation_token: String::new(),
        };
        store.insert_team_member(tm1);
        store.insert_team_member(tm2);

        let tok_admin = auth.sign_user_jwt(&UserSessionClaims {
            user_id: admin_id.clone(),
            session_id: Some("sess-admin".into()),
            is_master_admin: true,
            exp: None,
        })?;
        let tok_member = auth.sign_user_jwt(&UserSessionClaims {
            user_id: member_id.clone(),
            session_id: Some("sess-member".into()),
            is_master_admin: false,
            exp: None,
        })?;
        let tok_other = auth.sign_user_jwt(&UserSessionClaims {
            user_id: other_id.clone(),
            session_id: Some("sess-other".into()),
            is_master_admin: false,
            exp: None,
        })?;

        let stub_mailer = Arc::new(StubMailer {
            configured: Some(true),
            fail: std::sync::atomic::AtomicBool::new(false),
        });
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::clone(&auth) as Arc<dyn AuthResolver>,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        state.cache = Some(cache.clone());
        state.atomic_cache = Some(cache.clone());
        state.account_mailer = stub_mailer.clone();
        let state = Arc::new(state);

        let mut h_admin = HeaderMap::new();
        h_admin.insert("authorization", format!("Bearer {tok_admin}").parse()?);
        let mut h_member = HeaderMap::new();
        h_member.insert("authorization", format!("Bearer {tok_member}").parse()?);
        let mut h_other = HeaderMap::new();
        h_other.insert("authorization", format!("Bearer {tok_other}").parse()?);

        // 1. sign_in_management across master admin, member with SSO+local projects, and server-wide SSO
        let r_adm =
            sign_in_management(State(state.clone()), h_admin.clone(), Query(HashMap::new()))
                .await?;
        assert_eq!(r_adm.status(), StatusCode::OK);
        let r_mem = sign_in_management(
            State(state.clone()),
            h_member.clone(),
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(r_mem.status(), StatusCode::OK);

        store
            .set_global_config(GlobalConfigState {
                require_sso_for_login: true,
                ..GlobalConfigState::default()
            })
            .await?;
        let r_srv_sso = sign_in_management(
            State(state.clone()),
            h_member.clone(),
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(r_srv_sso.status(), StatusCode::OK);
        store
            .set_global_config(GlobalConfigState::default())
            .await?;

        // 2. two_factor_auth_status + clear_two_factor_wrong_codes
        let r_2fa = two_factor_auth_status(
            State(state.clone()),
            h_member.clone(),
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(r_2fa.status(), StatusCode::OK);
        clear_two_factor_wrong_codes(&state, &member_id).await;

        // 3. profile_picture: invalid UUID, unauth, self (real bytes), master admin (real bytes), stranger (blank SVG)
        let pic_bad = profile_picture(
            State(state.clone()),
            HeaderMap::new(),
            Path("not-uuid".into()),
        )
        .await;
        assert_eq!(pic_bad.status(), StatusCode::OK);
        let pic_unauth = profile_picture(
            State(state.clone()),
            HeaderMap::new(),
            Path(member_id.clone()),
        )
        .await;
        assert_eq!(pic_unauth.status(), StatusCode::OK);
        let pic_self = profile_picture(
            State(state.clone()),
            h_member.clone(),
            Path(member_id.clone()),
        )
        .await;
        assert_eq!(pic_self.status(), StatusCode::OK);
        let pic_stranger = profile_picture(
            State(state.clone()),
            h_other.clone(),
            Path(member_id.clone()),
        )
        .await;
        assert_eq!(pic_stranger.status(), StatusCode::OK);

        // 4. admin_user_projects + admin_remove_user_from_project + admin_authentication_status
        let projects_res = admin_user_projects(
            State(state.clone()),
            Path(member_id.clone()),
            h_admin.clone(),
            Query(HashMap::from([
                ("skip".into(), "0".into()),
                ("limit".into(), "10".into()),
            ])),
        )
        .await?;
        assert_eq!(projects_res.0["count"], 2);

        let auth_st = admin_authentication_status(
            State(state.clone()),
            Path(member_id.clone()),
            h_admin.clone(),
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(auth_st.status(), StatusCode::OK);

        let rm_res = admin_remove_user_from_project(
            State(state.clone()),
            Path(member_id.clone()),
            h_admin.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"projectId": pid_local}).to_string()),
        )
        .await?;
        assert_eq!(rm_res.0["numberOfMembershipsDeleted"], 1);

        // 5. admin_send_password_reset_link (success + delivery failure rollback + empty email error)
        let send_ok = admin_send_password_reset_link(
            State(state.clone()),
            Path(member_id.clone()),
            h_admin.clone(),
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(send_ok.0["email"], "member@example.com");

        stub_mailer
            .fail
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(admin_send_password_reset_link(
            State(state.clone()),
            Path(member_id.clone()),
            h_admin.clone(),
            Query(HashMap::new()),
        )
        .await
        .is_err());

        // 6. apply_bulk_profile_row_store (update, skip unchanged, create missing vs skip missing)
        let actor_desc = describe_bulk_actor(&state, Some(&admin_id)).await;
        assert!(actor_desc.contains("Master Admin"));
        let mut outcome = BulkProfileImportOutcome {
            updated_count: 0,
            created_count: 0,
            skipped_count: 0,
            failed: Vec::new(),
        };
        let row_upd = CsvProfileRow {
            row_number: 2,
            email: "member@example.com".into(),
            name: Some("Member Renamed".into()),
            phone: Some("+15550001111".into()),
            timezone: Some("UTC".into()),
            language: Some("en".into()),
        };
        apply_bulk_profile_row_store(
            &state,
            &row_upd,
            "member@example.com",
            Some("en"),
            false,
            Some(&admin_id),
            &actor_desc,
            &mut outcome,
        )
        .await?;
        assert_eq!(outcome.updated_count, 1);

        let row_same = CsvProfileRow {
            row_number: 3,
            email: "member@example.com".into(),
            name: Some("Member Renamed".into()),
            phone: None,
            timezone: Some("UTC".into()),
            language: None,
        };
        apply_bulk_profile_row_store(
            &state,
            &row_same,
            "member@example.com",
            None,
            false,
            Some(&admin_id),
            &actor_desc,
            &mut outcome,
        )
        .await?;
        assert_eq!(outcome.skipped_count, 1);

        let row_new = CsvProfileRow {
            row_number: 4,
            email: "brandnew@example.com".into(),
            name: Some("Brand New".into()),
            phone: None,
            timezone: Some("UTC".into()),
            language: None,
        };
        apply_bulk_profile_row_store(
            &state,
            &row_new,
            "brandnew@example.com",
            None,
            false,
            Some(&admin_id),
            &actor_desc,
            &mut outcome,
        )
        .await?;
        assert_eq!(outcome.skipped_count, 2);
        apply_bulk_profile_row_store(
            &state,
            &row_new,
            "brandnew@example.com",
            None,
            true,
            Some(&admin_id),
            &actor_desc,
            &mut outcome,
        )
        .await?;
        assert_eq!(outcome.created_count, 1);

        // 7. PG-backed admin_user_projects + apply_bulk_profile_row_pg
        if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
            let pg_pid = Uuid::new_v4();
            let pg_uid = Uuid::new_v4();
            let pg_team = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, 'PG Profile Proj', $2, NOW(), NOW(), 1)"#,
            )
            .bind(pg_pid)
            .bind(format!("pp-{}", pg_pid.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, 'pguser@example.com', 'PG User', 'pg-user', NOW(), NOW(), 1)"#,
            )
            .bind(pg_uid)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'Core', 'core', NOW(), NOW(), 1)"#,
            )
            .bind(pg_team)
            .bind(pg_pid)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pg_pid)
            .bind(pg_team)
            .bind(pg_uid)
            .execute(&pool)
            .await?;

            let pg_auth = Arc::new(InMemoryAuthResolver::new("pa-pg-jwt"));
            let tok_pg = pg_auth.sign_user_jwt(&UserSessionClaims {
                user_id: admin_id.clone(),
                session_id: Some("sess-pg-admin".into()),
                is_master_admin: true,
                exp: None,
            })?;
            let pg_state = Arc::new(CoreDomainState::with_in_memory_providers(
                CoreDomainConfig::default(),
                Arc::clone(&pg_auth) as Arc<dyn AuthResolver>,
                Arc::new(crate::PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>,
            ));
            let mut h_pg = HeaderMap::new();
            h_pg.insert("authorization", format!("Bearer {tok_pg}").parse()?);

            let pg_proj_res = admin_user_projects(
                State(pg_state.clone()),
                Path(pg_uid.to_string()),
                h_pg,
                Query(HashMap::new()),
            )
            .await?;
            assert_eq!(pg_proj_res.0["count"], 1);

            let mut pg_out = BulkProfileImportOutcome {
                updated_count: 0,
                created_count: 0,
                skipped_count: 0,
                failed: Vec::new(),
            };
            let pg_row_upd = CsvProfileRow {
                row_number: 2,
                email: "pguser@example.com".into(),
                name: Some("PG User Updated".into()),
                phone: Some("+15552223333".into()),
                timezone: Some("UTC".into()),
                language: Some("en".into()),
            };
            apply_bulk_profile_row_pg(
                &pg_state,
                &pool,
                &pg_row_upd,
                "pguser@example.com",
                Some("en"),
                true,
                None,
                "Admin",
                &mut pg_out,
            )
            .await?;
            assert_eq!(pg_out.updated_count, 1);

            // Second apply with identical values skips
            apply_bulk_profile_row_pg(
                &pg_state,
                &pool,
                &pg_row_upd,
                "pguser@example.com",
                Some("en"),
                false,
                None,
                "Admin",
                &mut pg_out,
            )
            .await?;
            assert_eq!(pg_out.skipped_count, 1);

            // Missing user create vs skip
            let pg_row_new = CsvProfileRow {
                row_number: 3,
                email: "created-pg@example.com".into(),
                name: Some("Created PG".into()),
                phone: None,
                timezone: None,
                language: None,
            };
            apply_bulk_profile_row_pg(
                &pg_state,
                &pool,
                &pg_row_new,
                "created-pg@example.com",
                None,
                false,
                None,
                "Admin",
                &mut pg_out,
            )
            .await?;
            assert_eq!(pg_out.skipped_count, 2);
            apply_bulk_profile_row_pg(
                &pg_state,
                &pool,
                &pg_row_new,
                "created-pg@example.com",
                None,
                true,
                None,
                "Admin",
                &mut pg_out,
            )
            .await?;
            assert_eq!(pg_out.created_count, 1);
        }
        Ok(())
    }
}

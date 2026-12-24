//! Where the email service reads the server's saved email settings and writes what it
//! keeps of each email, over Node's tables, as Node's services read and write them: the
//! `GlobalConfig` row's email columns (`Notification/Config.ts`, decrypted as
//! `DatabaseService` decrypts them), an email's `EmailLog` row (`EmailLogService.create`),
//! the server's own `ServerEmailLog` row (`ServerEmailLogWriter`), the on-call page's
//! notification an email was sent for (`OnCallNotificationStatus.recordSendResult`), and
//! whether a master admin blocked the email's project (`ProjectService.isProjectBlocked`).
//!
//! Every read and write goes through the server's one [`PgService`], as OneUptime itself
//! (root): each table's hooks, column checks and emitters run as Node's `DatabaseService`
//! runs them.

use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::enterprise_features::{
    help_and_support_is_active, CommunityEditionFeatures, EnterpriseFeatures,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{parse_inline_image_data_uri, InlineImageMimeType, MAX_CARRIED_LOGO_BYTES};
use serde_json::{Map, Value};
use url::Url;
use uuid::Uuid;

use crate::email_log::{js_slice, EmailLogRow, MAX_EMAIL_STATUS_MESSAGE_LENGTH};
use crate::email_logos::MAX_LOGO_FILE_BYTES;
use crate::email_settings::ServerEmailSettings;
use crate::email_templates::EmailBranding;
use crate::handlebars::is_js_space;
use crate::notification_records::NotificationRecords;
use crate::sending_health::{
    record_project_sending_outcome, record_server_sending_outcome, ProjectSenderType,
    ProjectSendingOutcome, ProjectSendingPart, ServerSendingChannel, ServerSendingOutcome,
};
use crate::white_label_gate::is_white_label_allowed;
use chrono::Utc;

/// The row the server's settings are saved in (`ObjectID.getZeroObjectID()`).
pub const GLOBAL_CONFIG_ID: &str = "00000000-0000-0000-0000-000000000000";

/// How often a notification's status is tried before it is left
/// (`MAX_NOTIFICATION_WRITE_ATTEMPTS`): it kept changing under every try.
pub const MAX_NOTIFICATION_WRITE_ATTEMPTS: usize = 3;

/// What the stuck check writes of a notification no result came back for
/// (`STUCK_NOTIFICATION_STATUS_MESSAGE`): a send that finishes late writes over it.
pub const STUCK_NOTIFICATION_STATUS_MESSAGE: &str =
    "Sending did not finish within 15 minutes, so this notification may not have been sent.";

/// Where the email service reads and writes (see the top of this file): what every
/// sender reads and writes ([`NotificationRecords`]), and an email's own.
#[async_trait]
pub trait EmailStore: NotificationRecords {
    /// The server's saved email settings (`GlobalConfig`'s email columns, decrypted), or
    /// `None` when there is no row.
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError>;

    /// Writes an email's Email Log row (`EmailLogService.create`, as root).
    async fn create_email_log(&self, row: &EmailLogRow) -> Result<(), DbError>;

    /// Writes a row of the server's own email log (`ServerEmailLogService.create`, as
    /// root): `row` is [`crate::email_log::server_email_log_row`]'s.
    async fn create_server_email_log(&self, row: PgRow) -> Result<(), DbError>;

    /// Reads one `ProjectSMTPConfig` row by ID (decrypted as root), returning `None`
    /// when not found or when the store does not hold project SMTP configs.
    async fn project_smtp_config(&self, _id: &str) -> Result<Option<PgRow>, DbError> {
        Ok(None)
    }

    /// Records a real server-level email send outcome in `GlobalConfig.serverSendingHealth`
    /// (`#14455` Finding 2, `ServerSendingOutcomes`).
    async fn record_server_email_outcome(&self, _succeeded: bool, _reason: Option<&str>) {}

    /// Records a real project custom SMTP send outcome in `ProjectSMTPConfig.sendingHealth`
    /// (`#14455` Finding 2, `ProjectSendingOutcomes`).
    async fn record_project_smtp_outcome(
        &self,
        _project_id: &str,
        _smtp_config_id: &str,
        _succeeded: bool,
        _reason: Option<&str>,
    ) {
    }

    /// Loads saved Enterprise product branding and self-hosted support email from
    /// `GlobalConfig` (`#14452` Finding 5, `#14825`).
    async fn saved_email_branding(
        &self,
    ) -> Result<Option<(EmailBranding, Option<String>)>, DbError> {
        Ok(None)
    }

    /// Whether Enterprise Help & Support customisation is currently active for this server
    /// (`#14825`): used by `MailService` to avoid serving a cached custom support address
    /// after an Enterprise license lapses (or withholding one after it renews).
    fn is_help_and_support_active(&self) -> bool {
        false
    }

    /// Whether the installation may show its own name and logo right now
    /// ([`crate::set_white_label_gate`]): asked for every email, so that one never shows what
    /// was read before the license lapsed, nor OneUptime's name after it was renewed.
    fn is_white_label_active(&self) -> bool {
        false
    }

    /// The file of a status page's logo as it was uploaded, when the status page is not archived
    /// and the file belongs to the same project (`StatusPageEmailLogo.isLogoServed` +
    /// `StatusPageCarriedLogo`, `A4-T3-11`).
    async fn status_page_logo_bytes(
        &self,
        _status_page_id: &str,
    ) -> Result<Option<Vec<u8>>, DbError> {
        Ok(None)
    }
}

/// The `ProjectSMTPConfig` columns read when constructing a project's [`crate::email_settings::EmailServer`].
const PROJECT_SMTP_CONFIG_COLUMNS: [&str; 26] = [
    "_id",
    "projectId",
    "name",
    "username",
    "password",
    "hostname",
    "port",
    "fromEmail",
    "fromName",
    "secure",
    "transportType",
    "authType",
    "clientId",
    "clientSecret",
    "tokenUrl",
    "scope",
    "oauthProviderType",
    "amazonSesAccessKeyId",
    "amazonSesSecretAccessKey",
    "amazonSesRegion",
    "amazonSesAuthenticationType",
    "amazonSesRoleArn",
    "sendgridApiKey",
    "mailgunApiKey",
    "mailgunDomain",
    "mailgunRegion",
];

/// Additional HTTP API credential columns on `ProjectSMTPConfig`.
const PROJECT_SMTP_CONFIG_EXTRA_COLUMNS: [&str; 2] = ["postmarkServerToken", "resendApiKey"];

/// The `GlobalConfig` columns the email settings are read from.
pub(crate) const SETTINGS_COLUMNS: [&str; 35] = [
    "emailServerType",
    "isSMTPSecure",
    "smtpTransportType",
    "smtpAuthType",
    "smtpHost",
    "smtpPort",
    "smtpUsername",
    "smtpPassword",
    "smtpFromEmail",
    "smtpFromName",
    "smtpClientId",
    "smtpClientSecret",
    "smtpTokenUrl",
    "smtpScope",
    "smtpOAuthProviderType",
    "sendgridApiKey",
    "sendgridFromEmail",
    "sendgridFromName",
    "amazonSesAuthenticationType",
    "amazonSesAccessKeyId",
    "amazonSesSecretAccessKey",
    "amazonSesRegion",
    "amazonSesFromEmail",
    "amazonSesFromName",
    "mailgunApiKey",
    "mailgunDomain",
    "mailgunRegion",
    "mailgunFromEmail",
    "mailgunFromName",
    "postmarkServerToken",
    "postmarkFromEmail",
    "postmarkFromName",
    "resendApiKey",
    "resendFromEmail",
    "resendFromName",
];

/// The email store on PostgreSQL, through the server's [`PgService`].
/// Reads the server's own support email address from `GlobalConfig.helpAndSupport`
/// matching Node's `HelpAndSupportServerSettings.getOwnSupportEmail()` /
/// `getOwnSupportEmailAddress` (`#14825`): returns `Some(address)` only when
/// `supportEmail.choice == "email"` and `supportEmail.value` is a valid help email address
/// with no unsafe or control characters.
pub fn parse_own_support_email(help_and_support: &Value) -> Option<String> {
    let entry = help_and_support.get("supportEmail")?.as_object()?;
    if entry.get("choice").and_then(Value::as_str) != Some("email") {
        return None;
    }
    let raw = entry.get("value").and_then(Value::as_str)?;
    let address = raw.trim();
    if address.is_empty()
        || address.chars().any(|c| {
            c.is_whitespace()
                || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\\')
                || c < '\u{20}'
                || ('\u{7f}'..='\u{9f}').contains(&c)
        })
    {
        return None;
    }
    let (local, domain) = address.split_once('@')?;
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
    {
        return None;
    }
    Some(address.to_lowercase())
}

/// The longest product name (`PRODUCT_NAME_MAX_LENGTH`), in UTF-16 code units.
const MAX_PRODUCT_NAME_LENGTH: usize = 50;

/// The longest website address (`WEBSITE_URL_MAX_LENGTH`), in UTF-16 code units.
const MAX_WEBSITE_URL_LENGTH: usize = 500;

/// How the installation names and shows itself in an email, of the `GlobalConfig` row's
/// branding columns (`readWhiteLabelSettings`, `toProductBranding`): a value that could not be
/// saved today is left out rather than shown.
///
/// The logo is the image itself, which goes inside the email, and only one every mail client
/// draws: a PNG, JPEG or GIF by its own bytes (`isLogoEmailSafe`). For a WebP or an SVG the
/// email shows the product's name.
fn read_saved_branding(row: &PgRow) -> EmailBranding {
    let saved = |column: &str| {
        row.get(column)
            .and_then(Value::as_str)
            .map(|value| value.trim_matches(is_js_space))
            .filter(|value| !value.is_empty())
    };
    EmailBranding {
        product_name: saved("brandingProductName")
            .filter(|name| is_usable_product_name(name))
            .map(str::to_owned),
        website_url: saved("brandingWebsiteUrl")
            .filter(|address| is_usable_website_url(address))
            .map(str::to_owned),
        email_logo_url: saved("brandingLogo")
            .and_then(parse_inline_image_data_uri)
            .filter(|logo| {
                matches!(
                    logo.mime_type,
                    InlineImageMimeType::Png | InlineImageMimeType::Jpeg | InlineImageMimeType::Gif
                ) && logo.byte_length <= MAX_CARRIED_LOGO_BYTES
            })
            .map(|logo| logo.data_uri),
    }
}

/// Whether a product may go by `name` (`ProductBrandingUtil.getProductNameProblem`): it sits
/// in subjects and titles, so no line breaks, and nothing that could be read as markup.
fn is_usable_product_name(name: &str) -> bool {
    name.encode_utf16().count() <= MAX_PRODUCT_NAME_LENGTH
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '{' | '}'))
}

/// Whether "Powered by" may link to `address` (`getWebsiteUrlProblem`): a web address that
/// names a host, with no spaces, and no user name or password in it.
fn is_usable_website_url(address: &str) -> bool {
    let names_a_host = ["http://", "https://"].iter().any(|scheme| {
        address
            .split_at_checked(scheme.len())
            .is_some_and(|(start, rest)| {
                start.eq_ignore_ascii_case(scheme) && !rest.starts_with(['/', '?', '#'])
            })
    });
    names_a_host
        && address.encode_utf16().count() <= MAX_WEBSITE_URL_LENGTH
        && !address.chars().any(is_js_space)
        && Url::parse(address)
            .is_ok_and(|url| url.username().is_empty() && url.password().is_none())
}

#[derive(Debug, Clone)]
pub struct PgEmailStore {
    service: Arc<PgService>,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
}

impl PgEmailStore {
    /// The store reading and writing through `service`: the server's one `PgService`,
    /// which holds the encryption secret and runs every model's hooks. Defaults to
    /// [`CommunityEditionFeatures`] so `GlobalConfig.helpAndSupport` never applies unless
    /// an Enterprise server attaches its live [`EnterpriseFeatures`] (`#14825`).
    pub fn new(service: Arc<PgService>) -> Self {
        Self {
            service,
            enterprise_features: Arc::new(CommunityEditionFeatures),
        }
    }

    /// Attaches the server's live [`EnterpriseFeatures`] so `GlobalConfig.helpAndSupport`
    /// is read only while `EnterpriseFeature.HelpAndSupport` is active (`#14825`).
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }
}

/// Why the table `name` is not there to read or write: never, as Node's schema always
/// holds it.
fn missing_table(name: &str) -> DbError {
    DbError::Database(format!("No table is named {name}."))
}

/// `{ column: true }` for each of `columns`.
fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// The status a notification's send result writes (`UserNotificationStatus`).
fn sent_status(is_sent: bool) -> &'static str {
    if is_sent {
        "Sent"
    } else {
        "Error"
    }
}

/// Whether a send result may be written over a notification that says `status` and
/// `status_message` (`SEND_RESULT_MOVES_ON_FROM`, `orSettledAsStuck`): over Sending, or
/// over the stuck check's verdict when the row has a version to write it at.
fn may_move_on(status: &str, status_message: Option<&str>, has_version: bool) -> bool {
    status == "Sending"
        || (has_version
            && status == "Error"
            && status_message == Some(STUCK_NOTIFICATION_STATUS_MESSAGE))
}

#[async_trait]
impl EmailStore for PgEmailStore {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            Value::String(GLOBAL_CONFIG_ID.to_string()),
        );
        let found = self
            .service
            .find_by(
                find_table("GlobalConfig").ok_or(missing_table("GlobalConfig"))?,
                query,
                Some(&select(&SETTINGS_COLUMNS)),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found.rows.first().map(ServerEmailSettings::from_saved_row))
    }

    async fn create_email_log(&self, row: &EmailLogRow) -> Result<(), DbError> {
        self.service
            .create(
                find_table("EmailLog").ok_or(missing_table("EmailLog"))?,
                row.to_row(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await
            .map(|_| ())
    }

    async fn create_server_email_log(&self, row: PgRow) -> Result<(), DbError> {
        self.service
            .create(
                find_table("ServerEmailLog").ok_or(missing_table("ServerEmailLog"))?,
                row,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await
            .map(|_| ())
    }

    async fn project_smtp_config(&self, id: &str) -> Result<Option<PgRow>, DbError> {
        let mut columns = select(&PROJECT_SMTP_CONFIG_COLUMNS);
        for extra in PROJECT_SMTP_CONFIG_EXTRA_COLUMNS {
            columns.insert(extra.to_string(), Value::Bool(true));
        }
        self.service
            .find_one_by_id(
                find_table("ProjectSMTPConfig").ok_or(missing_table("ProjectSMTPConfig"))?,
                object_id(id)?,
                Some(&columns),
                &InteractionProps::root(),
            )
            .await
    }

    async fn record_server_email_outcome(&self, succeeded: bool, reason: Option<&str>) {
        let Some(pool) = self.service.primary_pool() else {
            return;
        };
        let outcome = if succeeded {
            ServerSendingOutcome::success(ServerSendingChannel::Email)
        } else {
            ServerSendingOutcome::failure(
                ServerSendingChannel::Email,
                reason.unwrap_or("Email send failed."),
                None,
            )
        };
        if let Err(err) = record_server_sending_outcome(pool, &outcome).await {
            tracing::warn!(error = %err, "Failed to record server email sending outcome");
        }
    }

    async fn record_project_smtp_outcome(
        &self,
        project_id: &str,
        smtp_config_id: &str,
        succeeded: bool,
        reason: Option<&str>,
    ) {
        let Some(pool) = self.service.primary_pool() else {
            return;
        };
        let (Ok(pid), Ok(sid)) = (
            Uuid::try_parse(project_id.trim()),
            Uuid::try_parse(smtp_config_id.trim()),
        ) else {
            return;
        };
        let outcome = ProjectSendingOutcome {
            project_id: pid,
            sender_type: ProjectSenderType::SmtpConfig,
            sender_id: sid,
            part: ProjectSendingPart::Email,
            succeeded,
            failure_reason: reason.map(str::to_owned),
            error_code: None,
            at: Utc::now(),
        };
        if let Err(err) = record_project_sending_outcome(pool, &outcome, None).await {
            tracing::warn!(error = %err, "Failed to record project SMTP sending outcome");
        }
    }

    async fn saved_email_branding(
        &self,
    ) -> Result<Option<(EmailBranding, Option<String>)>, DbError> {
        // The license decides before anything is read: what is saved is kept, and not shown.
        let may_show_own_branding = self.is_white_label_active();
        let may_show_own_support = self.is_help_and_support_active();
        if !may_show_own_branding && !may_show_own_support {
            return Ok(None);
        }
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            Value::String(GLOBAL_CONFIG_ID.to_string()),
        );
        let cols = select(&[
            "brandingProductName",
            "brandingWebsiteUrl",
            "brandingLogo",
            "helpAndSupport",
        ]);
        let found = self
            .service
            .find_by(
                find_table("GlobalConfig").ok_or(missing_table("GlobalConfig"))?,
                query,
                Some(&cols),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let Some(row) = found.rows.first() else {
            return Ok(None);
        };
        let branding = if may_show_own_branding {
            read_saved_branding(row)
        } else {
            EmailBranding::default()
        };
        let support_email = if may_show_own_support {
            row.get("helpAndSupport").and_then(parse_own_support_email)
        } else {
            None
        };
        if branding == EmailBranding::default() && support_email.is_none() {
            return Ok(None);
        }
        Ok(Some((branding, support_email)))
    }

    fn is_help_and_support_active(&self) -> bool {
        help_and_support_is_active(self.enterprise_features.as_ref())
    }

    fn is_white_label_active(&self) -> bool {
        is_white_label_allowed()
    }

    async fn status_page_logo_bytes(
        &self,
        status_page_id: &str,
    ) -> Result<Option<Vec<u8>>, DbError> {
        let Some(pool) = self.service.primary_pool() else {
            return Ok(None);
        };
        let Ok(page_uuid) = Uuid::parse_str(status_page_id.trim()) else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"
            SELECT f."file"
            FROM "StatusPage" sp
            INNER JOIN "File" f
              ON f."_id" = sp."logoFileId"
             AND f."deletedAt" IS NULL
             AND f."projectId" = sp."projectId"
            WHERE sp."_id" = $1
              AND sp."deletedAt" IS NULL
              AND COALESCE(sp."isArchived", false) = false
              AND octet_length(f."file") BETWEEN 1 AND $2
            LIMIT 1
            "#,
        )
        .bind(page_uuid)
        .bind(MAX_LOGO_FILE_BYTES as i64)
        .fetch_optional(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))
    }
}

/// An id Node reads as an `ObjectID`, refused in a database error's words when it is not
/// one.
fn object_id(id: &str) -> Result<Uuid, DbError> {
    Uuid::parse_str(id)
        .map_err(|_| DbError::BadData(format!("Invalid id {id}: it is not an ObjectID.")))
}

#[async_trait]
impl NotificationRecords for PgEmailStore {
    async fn is_project_blocked(&self, project_id: &str) -> Result<bool, DbError> {
        let projects = find_table("Project").ok_or(missing_table("Project"))?;
        let props = InteractionProps {
            ignore_hooks: true,
            ..InteractionProps::root()
        };
        let project = self
            .service
            .find_one_by_id(
                projects,
                object_id(project_id)?,
                Some(&select(&["isBlocked"])),
                &props,
            )
            .await?;
        Ok(project
            .and_then(|row| row.get("isBlocked").and_then(Value::as_bool))
            .unwrap_or(false))
    }

    async fn record_send_result(
        &self,
        user_on_call_log_timeline_id: &str,
        is_sent: bool,
        status_message: &str,
    ) -> Result<bool, DbError> {
        let timelines =
            find_table("UserOnCallLogTimeline").ok_or(missing_table("UserOnCallLogTimeline"))?;
        let id = object_id(user_on_call_log_timeline_id)?;
        let read = select(&["_id", "status", "version", "statusMessage"]);
        let mut data = Map::new();
        data.insert(
            "status".to_string(),
            Value::String(sent_status(is_sent).to_string()),
        );
        data.insert(
            "statusMessage".to_string(),
            Value::String(js_slice(status_message, MAX_EMAIL_STATUS_MESSAGE_LENGTH)),
        );
        for _ in 0..MAX_NOTIFICATION_WRITE_ATTEMPTS {
            let notification = self
                .service
                .find_one_by_id(timelines, id, Some(&read), &InteractionProps::root())
                .await?
                .unwrap_or_default();
            let status = notification
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let version = notification.get("version").and_then(Value::as_i64);
            let message = notification.get("statusMessage").and_then(Value::as_str);
            if status.is_empty() || !may_move_on(status, message, version.is_some()) {
                return Ok(false);
            }
            // At the version read: a write landing meanwhile leaves no row to write.
            let mut query = Map::new();
            query.insert("_id".to_string(), Value::String(id.to_string()));
            query.insert("status".to_string(), Value::String(status.to_string()));
            if let Some(version) = version {
                query.insert("version".to_string(), Value::from(version));
            }
            let written = self
                .service
                .update_one_by(timelines, query, data.clone(), &InteractionProps::root())
                .await?;
            if written > 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod email_store_unit_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_own_support_email_validates_choice_chars_and_domain_strictly() {
        assert_eq!(
            parse_own_support_email(&json!({
                "supportEmail": { "choice": "email", "value": "  Support@Example.COM  " }
            }))
            .as_deref(),
            Some("support@example.com")
        );
        for rejected in [
            json!({}),
            json!({ "supportEmail": { "choice": "url", "value": "a@example.com" } }),
            json!({ "supportEmail": { "choice": "email", "value": "   " } }),
            json!({ "supportEmail": { "choice": "email", "value": "bad space@example.com" } }),
            json!({ "supportEmail": { "choice": "email", "value": "bad<x>@example.com" } }),
            json!({ "supportEmail": { "choice": "email", "value": "bad\x07@example.com" } }),
            json!({ "supportEmail": { "choice": "email", "value": "no-at-sign" } }),
            json!({ "supportEmail": { "choice": "email", "value": "@example.com" } }),
            json!({ "supportEmail": { "choice": "email", "value": "a@b@example.com" } }),
            json!({ "supportEmail": { "choice": "email", "value": "a@nodot" } }),
            json!({ "supportEmail": { "choice": "email", "value": "a@.example.com" } }),
            json!({ "supportEmail": { "choice": "email", "value": "a@example.com." } }),
        ] {
            assert_eq!(parse_own_support_email(&rejected), None, "{rejected}");
        }
    }
}

//! `EnterpriseLicense`'s hooks, as Node's `EnterpriseLicenseService` has
//! them (`packages/Common/Server/Services/EnterpriseLicenseService.ts`), for
//! the licenses the license server issues: a license created with no key
//! gets one from the server's random source, its other contacts are kept as
//! one list of addresses, it is emailed to its customer unless whoever made
//! it said not to, and every license issued, changed or deleted is told in
//! the log, with who did it (`EnterpriseLicenseAudit`).
//!
//! Not here yet: the `enterprise_license_issued` marketing conversion Node
//! queues once a license is issued (`MarketingEventUtil.emitInBackground`),
//! which waits for a producer of the MarketingEvent queue.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use ou_base_api::session_token::is_valid_email;
use ou_config::js;
use ou_db_pg::{
    unwrap_typed_wire_scalar, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry,
    PgRow, UpdateBy,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::queues::QueueName;
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// The table these hooks are for.
pub const ENTERPRISE_LICENSE_TABLE: &str = "EnterpriseLicense";

/// How many random bytes a key the server makes holds: 256 bits, written as
/// 64 hex characters (`ENTERPRISE_LICENSE_KEY_RANDOM_BYTES`).
pub const ENTERPRISE_LICENSE_KEY_RANDOM_BYTES: usize = 32;

/// How many other contacts a license keeps (`MAX_OTHER_LICENSE_CONTACTS`).
pub const MAX_OTHER_LICENSE_CONTACTS: usize = 10;

/// The columns whose writes the audit lines tell, in the model's order
/// (`ENTERPRISE_LICENSE_AUDITED_COLUMNS`): every column but the record's own
/// and the license server's bookkeeping.
pub const ENTERPRISE_LICENSE_AUDITED_COLUMNS: [&str; 9] = [
    "companyName",
    "email",
    "licenseKey",
    "expiresAt",
    "annualContractValue",
    "isEvaluationLicense",
    "canBeWhiteLabelled",
    "userLimit",
    "otherContactEmails",
];

/// The audited columns whose values a line never prints, only that they
/// changed (`VALUE_NOT_PRINTED`).
const VALUE_NOT_PRINTED: [&str; 2] = ["email", "otherContactEmails"];

/// What Node refuses other contacts that are not text with.
pub const OTHER_CONTACTS_REFUSED: &str =
    "Other contacts must be email addresses, separated by commas.";

/// Event type for the outbound `enterprise_license_issued` marketing conversion.
pub const ENTERPRISE_LICENSE_ISSUED_EVENT_TYPE: &str = "enterprise_license_issued";

/// Late-bound sink for enqueueing `MarketingEvent` jobs from `EnterpriseLicenseHooks`.
#[derive(Clone, Default)]
pub struct LicenseMarketingSinkCell {
    inner: Arc<RwLock<Option<Arc<dyn MarketingEventSink>>>>,
}

impl fmt::Debug for LicenseMarketingSinkCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseMarketingSinkCell")
            .field("configured", &self.inner.read().is_some())
            .finish()
    }
}

impl LicenseMarketingSinkCell {
    /// Installs `sink` as the active marketing event sink.
    pub fn set(&self, sink: Arc<dyn MarketingEventSink>) {
        *self.inner.write() = Some(sink);
    }

    fn get(&self) -> Option<Arc<dyn MarketingEventSink>> {
        self.inner.read().clone()
    }
}

/// Sink that queues an outbound `MarketingEvent` payload.
#[async_trait]
pub trait MarketingEventSink: Send + Sync + fmt::Debug {
    /// Queues `event` under `event_id` for delivery by `MarketingEventConsumer`.
    async fn enqueue_event(&self, event_id: &str, event: Value);
}

/// Production [`MarketingEventSink`] writing to `PgJobQueue` (`QueueName::MarketingEvent`).
#[derive(Debug, Clone)]
pub struct PgMarketingEventSink {
    pool: PgPool,
}

impl PgMarketingEventSink {
    /// Wraps `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl MarketingEventSink for PgMarketingEventSink {
    async fn enqueue_event(&self, event_id: &str, event: Value) {
        let queue = PgJobQueue::new(self.pool.clone());
        let mut job = EnqueueJob::new(
            QueueName::MarketingEvent.as_str(),
            json!({ "jobName": "MarketingEvent", "data": event }),
        );
        job.idempotency_key = Some(event_id.to_string());
        if let Err(err) = queue.enqueue(&job).await {
            tracing::warn!(%err, event_id, "failed to enqueue enterprise_license_issued marketing event");
        }
    }
}

/// Builds the outbound `enterprise_license_issued` marketing conversion payload
/// matching Node's `EnterpriseLicenseService.onCreateSuccess`.
pub fn build_license_issued_marketing_event(license: &PgRow) -> (String, Value) {
    let id = text_of(license, "_id").unwrap_or_default();
    let event_id = format!("{ENTERPRISE_LICENSE_ISSUED_EVENT_TYPE}:{id}");
    let email = text_of(license, "email")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let email_hash = email
        .as_deref()
        .map(|e| hex::encode(Sha256::digest(e.as_bytes())));
    let occurred_at = license
        .get("createdAt")
        .and_then(|v| {
            let s = js_string(v);
            moment(js::trim(&s))
        })
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let expires_at = license.get("expiresAt").and_then(|v| {
        let s = js_string(v);
        moment(js::trim(&s)).map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    });
    let acv = license
        .get("annualContractValue")
        .map(as_node_reads)
        .filter(|v| !v.is_null())
        .unwrap_or(Value::Null);
    let user_limit = license
        .get("userLimit")
        .map(as_node_reads)
        .filter(|v| !v.is_null())
        .unwrap_or(Value::Null);
    let is_eval = license
        .get("isEvaluationLicense")
        .map(as_node_reads)
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let company_name = text_of(license, "companyName").unwrap_or_default();

    let payload = json!({
        "eventType": ENTERPRISE_LICENSE_ISSUED_EVENT_TYPE,
        "eventId": event_id,
        "occurredAt": occurred_at,
        "email": email,
        "emailHash": email_hash,
        "data": {
            "enterpriseLicenseId": id,
            "companyName": company_name,
            "annualContractValueInUSD": acv,
            "currency": "USD",
            "isEvaluationLicense": is_eval,
            "userLimit": user_limit,
            "expiresAt": expires_at,
        }
    });
    (event_id, payload)
}

/// Registers `EnterpriseLicense`'s hooks into `registry`.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    register_model_hooks_with_marketing(registry, Arc::new(LicenseMarketingSinkCell::default()))
}

/// Registers `EnterpriseLicense`'s hooks with an attached `marketing` event sink cell.
pub fn register_model_hooks_with_marketing(
    registry: &mut PgHookRegistry,
    marketing: Arc<LicenseMarketingSinkCell>,
) -> Result<(), HookRegistryError> {
    registry.register(
        ENTERPRISE_LICENSE_TABLE,
        Arc::new(EnterpriseLicenseHooks {
            kept: None,
            marketing,
        }),
    )
}

/// A key from the server's random source (`generateEnterpriseLicenseKey`):
/// [`ENTERPRISE_LICENSE_KEY_RANDOM_BYTES`] bytes as lower-case hex, made as
/// the server's opaque tokens are.
pub fn generate_enterprise_license_key() -> String {
    ou_auth::crypto_tokens::generate_opaque_token()
}

/// Whether `c` separates other contacts (`/[\s,;]+/`).
fn separates(c: char) -> bool {
    js::is_whitespace(c) || c == ',' || c == ';'
}

/// The addresses `text` lists, each once, lower-case, and what in it is no
/// address, as written (`EnterpriseLicenseContacts.parse`).
pub fn parse_license_contacts(text: &str) -> (Vec<String>, Vec<String>) {
    let mut emails: Vec<String> = Vec::new();
    let mut invalid: Vec<String> = Vec::new();
    for written in text.split(separates).filter(|part| !part.is_empty()) {
        let email = written.to_lowercase();
        if !is_valid_email(&email) {
            invalid.push(written.to_string());
        } else if !emails.contains(&email) {
            emails.push(email);
        }
    }
    (emails, invalid)
}

/// A license's other contacts as they are stored (`normalizeOtherContactEmails`):
/// each address once, lower-case, separated by commas, or nothing for an
/// empty list; what is no address, or a list longer than a license keeps,
/// is refused in Node's words.
pub fn normalize_other_contact_emails(value: Option<&Value>) -> Result<Option<String>, DbError> {
    let text = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) => text,
        Some(_) => return Err(DbError::BadData(OTHER_CONTACTS_REFUSED.to_string())),
    };
    let (emails, invalid) = parse_license_contacts(text);
    if !invalid.is_empty() {
        return Err(DbError::BadData(format!(
            "{OTHER_CONTACTS_REFUSED} These are not email addresses: {}.",
            invalid.join(", ")
        )));
    }
    if emails.len() > MAX_OTHER_LICENSE_CONTACTS {
        return Err(DbError::BadData(format!(
            "A license can have up to {MAX_OTHER_LICENSE_CONTACTS} other contacts."
        )));
    }
    Ok((!emails.is_empty()).then(|| emails.join(", ")))
}

/// `value` as Node's API reads it: a typed wire value (`{"_type": "DateTime",
/// "value": …}`) is the value it carries. Reading one never fails; were it
/// to, the value would read as nothing.
fn as_node_reads(value: &Value) -> Value {
    unwrap_typed_wire_scalar(value).unwrap_or_default()
}

/// `value` as JavaScript's `String(value)` writes it; null as an array's
/// `join` writes it, as nothing (every caller tells nothing apart first).
fn js_string(value: &Value) -> String {
    match as_node_reads(value) {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        // A whole number written as a float is written whole, as JavaScript has it.
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() => float.to_string(),
            _ => number.to_string(),
        },
        Value::String(text) => text,
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// Whether `value` is nothing: absent, null or empty text.
fn is_nothing(value: Option<&Value>) -> bool {
    match value.map(as_node_reads) {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(_) => false,
    }
}

/// The moment `text` names, as `new Date(text)` reads the forms Node and
/// PostgreSQL write; a time without an offset is the server's, UTC.
fn moment(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .map(|moment| moment.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
                .iter()
                .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
                .map(|naive| naive.and_utc())
        })
        .or_else(|| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map(|naive| naive.and_utc())
        })
}

/// The day `value` falls on, in UTC, or `value` as written when it is no
/// date (`toCalendarDay`); none for nothing.
fn to_calendar_day(value: Option<&Value>) -> Option<String> {
    if is_nothing(value) {
        return None;
    }
    let written = value.map(js_string).unwrap_or_default();
    Some(match moment(js::trim(&written)) {
        Some(moment) => moment.format("%Y-%m-%d").to_string(),
        None => written,
    })
}

/// A license key as a line may show it: its first and last four characters
/// (`EnterpriseLicenseUsageUtil.maskLicenseKey`).
pub fn mask_license_key(license_key: &str) -> String {
    let units: Vec<u16> = license_key.encode_utf16().collect();
    if units.len() <= 8 {
        return "••••••••".to_string();
    }
    let (first, rest) = units.split_at(4);
    let (_, last) = rest.split_at(rest.len() - 4);
    format!(
        "{}••••{}",
        String::from_utf16_lossy(first),
        String::from_utf16_lossy(last)
    )
}

/// `value` of `column` as a line shows it (`formatAuditedValue`).
pub fn format_audited_value(column: &str, value: Option<&Value>) -> String {
    if is_nothing(value) {
        return "none".to_string();
    }
    let written = value.map(js_string).unwrap_or_default();
    match column {
        "licenseKey" => mask_license_key(js::trim(&written)),
        "expiresAt" => to_calendar_day(value)
            .filter(|day| !day.is_empty())
            .unwrap_or_else(|| "none".to_string()),
        _ => written,
    }
}

/// Whether `before` and `after` of `column` are the same (`isSameValue`): the
/// same day for the expiry, the same text otherwise.
fn is_same_value(column: &str, before: Option<&Value>, after: Option<&Value>) -> bool {
    if column == "expiresAt" {
        return to_calendar_day(before) == to_calendar_day(after);
    }
    let normalize = |value: Option<&Value>| match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js::trim(&js_string(value)).to_string(),
    };
    normalize(before) == normalize(after)
}

/// The text of `column` in `license`, when it holds some.
fn text_of<'a>(license: &'a PgRow, column: &str) -> Option<&'a str> {
    license.get(column).and_then(Value::as_str)
}

/// A license as a line names it (`describeLicenseForAudit`): its id, its
/// company and its masked key.
pub fn describe_license_for_audit(license: &PgRow) -> String {
    let id = text_of(license, "_id").unwrap_or("unknown id");
    let company = text_of(license, "companyName")
        .map(js::trim)
        .filter(|company| !company.is_empty())
        .unwrap_or("no company name");
    let key = match text_of(license, "licenseKey").filter(|key| !key.is_empty()) {
        Some(key) => mask_license_key(js::trim(key)),
        None => "no key".to_string(),
    };
    format!("{id} ({company}, key {key})")
}

/// Who a line says made a change (`describeActorForAudit`).
pub fn describe_actor_for_audit(props: &InteractionProps) -> String {
    let user_id = props.user_id.as_deref().unwrap_or_default();
    if props.is_master_admin {
        let user_id = if user_id.is_empty() {
            "unknown"
        } else {
            user_id
        };
        return format!("master admin {user_id}");
    }
    if !user_id.is_empty() {
        return format!("user {user_id}");
    }
    "OneUptime".to_string()
}

/// The line telling that `license` was issued (`buildLicenseIssuedAuditLine`).
pub fn build_license_issued_audit_line(license: &PgRow, props: &InteractionProps) -> String {
    format!(
        "Enterprise license {}, expiring {}, issued by {}.",
        describe_license_for_audit(license),
        format_audited_value("expiresAt", license.get("expiresAt")),
        describe_actor_for_audit(props)
    )
}

/// The line telling that `license` was deleted (`buildLicenseDeletedAuditLine`).
pub fn build_license_deleted_audit_line(license: &PgRow, props: &InteractionProps) -> String {
    format!(
        "Enterprise license {}, expiring {}, deleted by {}.",
        describe_license_for_audit(license),
        format_audited_value("expiresAt", license.get("expiresAt")),
        describe_actor_for_audit(props)
    )
}

/// The audited columns `data` writes, in the model's order
/// (`getAuditedColumnsWritten`).
pub fn audited_columns_written(data: &Map<String, Value>) -> Vec<&'static str> {
    ENTERPRISE_LICENSE_AUDITED_COLUMNS
        .into_iter()
        .filter(|column| data.contains_key(*column))
        .collect()
}

/// The line telling what `written` changed of `before`, or none when it
/// changed nothing a line tells (`buildLicenseUpdatedAuditLine`).
pub fn build_license_updated_audit_line(
    before: &PgRow,
    written: &Map<String, Value>,
    props: &InteractionProps,
) -> Option<String> {
    let changes: Vec<String> = audited_columns_written(written)
        .into_iter()
        .filter(|column| !is_same_value(column, before.get(*column), written.get(*column)))
        .map(|column| {
            if VALUE_NOT_PRINTED.contains(&column) {
                return format!("{column} changed");
            }
            format!(
                "{column} {} -> {}",
                format_audited_value(column, before.get(column)),
                format_audited_value(column, written.get(column))
            )
        })
        .collect();
    if changes.is_empty() {
        return None;
    }
    Some(format!(
        "Enterprise license {} changed by {}: {}.",
        describe_license_for_audit(before),
        describe_actor_for_audit(props),
        changes.join("; ")
    ))
}

/// What the hooks read of a license before an update of its terms or a
/// delete (`AUDIT_SELECT`).
fn audit_select() -> Map<String, Value> {
    std::iter::once("_id")
        .chain(ENTERPRISE_LICENSE_AUDITED_COLUMNS)
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

/// The licenses a delete or an update is about, read before it is made
/// (`LicensesBeforeWrite`).
#[derive(Debug, Clone)]
struct LicensesBeforeWrite(Vec<PgRow>);

impl LicensesBeforeWrite {
    /// The licenses among them whose ids are `ids`.
    fn among<'a>(&'a self, ids: &'a [Uuid]) -> impl Iterator<Item = &'a PgRow> + 'a {
        self.0.iter().filter(move |license| {
            text_of(license, "_id")
                .and_then(|id| Uuid::parse_str(id).ok())
                .is_some_and(|id| ids.contains(&id))
        })
    }
}

/// `EnterpriseLicense`'s hooks (Node's `EnterpriseLicenseService`).
#[derive(Debug, Clone, Default)]
pub struct EnterpriseLicenseHooks {
    /// The audit lines, in order, when they are kept as well as logged.
    kept: Option<Arc<Mutex<Vec<String>>>>,
    /// Optional marketing conversion event sink for `enterprise_license_issued`.
    marketing: Arc<LicenseMarketingSinkCell>,
}

impl EnterpriseLicenseHooks {
    /// Hooks that keep their audit lines as well as logging them, and the
    /// lines they keep.
    pub fn kept() -> (Self, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = Some(Arc::clone(&lines));
        (
            Self {
                kept,
                marketing: Arc::new(LicenseMarketingSinkCell::default()),
            },
            lines,
        )
    }

    /// Attaches a custom marketing event sink for tests or server boot.
    pub fn with_marketing(self, marketing: Arc<LicenseMarketingSinkCell>) -> Self {
        Self { marketing, ..self }
    }

    /// Logs `line`, and keeps it when the lines are kept
    /// (`writeEnterpriseLicenseAuditLine`).
    fn write(&self, line: String) {
        tracing::info!("{line}");
        if let Some(lines) = &self.kept {
            lines.lock().push(line);
        }
    }
}

#[async_trait]
impl ModelHooks for EnterpriseLicenseHooks {
    /// A license created with no key gets one from the server's random
    /// source, and a key typed in is kept trimmed; its other contacts are
    /// kept as the list they are; it is emailed to its customer unless
    /// whoever made it said not to; and its customer has been told of no
    /// expiry yet (`onBeforeCreate`).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let provided = data
            .get("licenseKey")
            .and_then(Value::as_str)
            .map(js::trim)
            .unwrap_or_default()
            .to_string();
        let key = if provided.is_empty() {
            generate_enterprise_license_key()
        } else {
            provided
        };
        data.insert("licenseKey".to_string(), Value::String(key));
        match normalize_other_contact_emails(data.get("otherContactEmails"))? {
            Some(contacts) => {
                data.insert("otherContactEmails".to_string(), Value::String(contacts));
            }
            None => {
                data.remove("otherContactEmails");
            }
        }
        if data.get("isLicenseEmailPending").is_none_or(Value::is_null) {
            data.insert("isLicenseEmailPending".to_string(), Value::Bool(true));
        }
        data.remove("customerNotifiedExpiresAt");
        Ok(OnCreate::new(create_by))
    }

    /// Who issued it, in the log (`onCreateSuccess`), plus the `enterprise_license_issued`
    /// marketing conversion event.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.write(build_license_issued_audit_line(
            &created,
            &on_create.create_by.props,
        ));
        if let Some(sink) = self.marketing.get() {
            let (event_id, payload) = build_license_issued_marketing_event(&created);
            sink.enqueue_event(&event_id, payload).await;
        }
        Ok(created)
    }

    /// Other contacts are kept as the create keeps them; and an update that
    /// writes a license's terms reads the licenses it changes first, and is
    /// held to them, so the line can say what each term was (`onBeforeUpdate`).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("otherContactEmails") {
            let contacts =
                normalize_other_contact_emails(update_by.data.get("otherContactEmails"))?;
            update_by.data.insert(
                "otherContactEmails".to_string(),
                contacts.map_or(Value::Null, Value::String),
            );
        }
        if audited_columns_written(&update_by.data).is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let licenses = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &audit_select())
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(LicensesBeforeWrite(licenses)),
        ))
    }

    /// What each license the update changed was, and is, in the log
    /// (`onUpdateSuccess`).
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_update.carry_forward.get::<LicensesBeforeWrite>() else {
            return Ok(());
        };
        let update_by = &on_update.update_by;
        for license in carried.among(updated_ids) {
            if let Some(line) =
                build_license_updated_audit_line(license, &update_by.data, &update_by.props)
            {
                self.write(line);
            }
        }
        Ok(())
    }

    /// The licenses a delete removes, read before it, and the delete held to
    /// them, so the line can name each one once it is gone (`onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let licenses = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &audit_select())
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(LicensesBeforeWrite(licenses)),
        ))
    }

    /// Each license deleted, and who deleted it, in the log (`onDeleteSuccess`).
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_delete.carry_forward.get::<LicensesBeforeWrite>() else {
            return Ok(());
        };
        for license in carried.among(deleted_ids) {
            self.write(build_license_deleted_audit_line(
                license,
                &on_delete.delete_by.props,
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct CapturingSink(Mutex<Vec<(String, Value)>>);

    #[async_trait]
    impl MarketingEventSink for CapturingSink {
        async fn enqueue_event(&self, event_id: &str, event: Value) {
            self.0.lock().push((event_id.to_string(), event));
        }
    }

    #[tokio::test]
    async fn builds_enterprise_license_issued_marketing_event() {
        let mut row = Map::new();
        row.insert("_id".to_string(), json!("lic-123"));
        row.insert("companyName".to_string(), json!("Acme Corp"));
        row.insert("email".to_string(), json!(" Buyer@Acme.com "));
        row.insert("annualContractValue".to_string(), json!(24000));
        row.insert("userLimit".to_string(), json!(50));
        row.insert("isEvaluationLicense".to_string(), json!(false));
        row.insert("createdAt".to_string(), json!("2026-12-01T12:00:00Z"));
        row.insert("expiresAt".to_string(), json!("2027-12-01T00:00:00Z"));

        let (event_id, payload) = build_license_issued_marketing_event(&row);
        assert_eq!(event_id, "enterprise_license_issued:lic-123");
        assert_eq!(payload["eventType"], "enterprise_license_issued");
        assert_eq!(payload["email"], "buyer@acme.com");
        assert!(payload["emailHash"].as_str().is_some_and(|h| h.len() == 64));
        assert_eq!(payload["data"]["annualContractValueInUSD"], 24000);
        assert_eq!(payload["data"]["currency"], "USD");
        assert_eq!(payload["data"]["userLimit"], 50);

        let cell = Arc::new(LicenseMarketingSinkCell::default());
        assert!(format!("{cell:?}").contains("configured: false"));
        let sink = Arc::new(CapturingSink::default());
        sink.enqueue_event(&event_id, payload).await;
        assert_eq!(sink.0.lock().len(), 1);
        cell.set(sink);
        assert!(format!("{cell:?}").contains("configured: true"));
        let (hooks, _) = EnterpriseLicenseHooks::kept();
        let _ = hooks.with_marketing(cell);
    }
}

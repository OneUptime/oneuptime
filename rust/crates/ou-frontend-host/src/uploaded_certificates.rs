//! The certificate a customer uploads for a custom domain, checked as it is saved (Node's
//! `UploadedCertificate.assertCreateIsServable` and `assertUpdateIsServable`): the domain of a
//! status page, a dashboard or a form that serves its own certificate has a pair the server can
//! serve and browsers accept. With the certificate it keeps when that one ends, which Setup
//! health, the Custom Domains page and the emails to the project's owners read.

use crate::acme::{uploaded_certificate_expiry, validate_uploaded_custom_domain_certificate};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use std::sync::Arc;

const SERVES_ITS_OWN: &str = "isCustomCertificate";
const CERTIFICATE: &str = "customCertificate";
const PRIVATE_KEY: &str = "customCertificateKey";
const EXPIRES_AT: &str = "customCertificateExpiresAt";
const DOMAIN: &str = "fullDomain";

/// Registers the check of each kind of custom domain, after the hooks that work out a new
/// domain's full name.
pub fn register_uploaded_certificate_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for table in ["StatusPageDomain", "DashboardDomain", "FormDomain"] {
        registry.register_additional(table, Arc::new(UploadedCertificateHooks))?;
    }
    Ok(())
}

#[derive(Debug)]
struct UploadedCertificateHooks;

#[async_trait]
impl ModelHooks for UploadedCertificateHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(expires_at) = normalize(&mut create_by.data) {
            create_by.data.insert(EXPIRES_AT.to_string(), expires_at);
        }
        check_servable(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    /// Each domain an update writes is checked as the update leaves it: a renewed certificate
    /// with the key the domain has, say, which the edit form leaves blank as it never shows one.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(expires_at) = normalize(&mut update_by.data) {
            update_by
                .server_set_columns
                .insert(EXPIRES_AT.to_string(), expires_at);
        }
        let is_written = |column: &&str| update_by.data.contains_key(*column);
        let turns_it_off = is_written(&SERVES_ITS_OWN) && !serves_its_own(&update_by.data);
        let writes_one = [SERVES_ITS_OWN, CERTIFICATE, PRIVATE_KEY]
            .iter()
            .any(is_written);
        if writes_one && !turns_it_off {
            let select: Map<String, Value> = [SERVES_ITS_OWN, CERTIFICATE, PRIVATE_KEY, DOMAIN]
                .into_iter()
                .map(|column| (column.to_string(), Value::Bool(true)))
                .collect();
            let domains = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for mut domain in domains {
                domain.extend(update_by.data.clone());
                check_servable(&domain)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// The certificate and the key a write holds as they are stored, without the blank lines and
/// spaces a paste picks up around them; when the write sets the certificate, when that one ends,
/// or null for none.
fn normalize(data: &mut PgRow) -> Option<Value> {
    for column in [CERTIFICATE, PRIVATE_KEY] {
        if let Some(trimmed) = text(data, column).map(|text| Value::String(text.trim().to_string()))
        {
            data.insert(column.to_string(), trimmed);
        }
    }
    data.contains_key(CERTIFICATE).then(|| {
        text(data, CERTIFICATE)
            .and_then(uploaded_certificate_expiry)
            .map_or(Value::Null, |at| {
                Value::String(at.to_rfc3339_opts(SecondsFormat::Millis, true))
            })
    })
}

/// Refuses a domain that serves its own certificate without a pair that works, in Node's words.
fn check_servable(domain: &PgRow) -> Result<(), DbError> {
    if !serves_its_own(domain) {
        return Ok(());
    }
    validate_uploaded_custom_domain_certificate(
        text(domain, DOMAIN).unwrap_or_default(),
        text(domain, CERTIFICATE),
        text(domain, PRIVATE_KEY),
        Utc::now(),
    )
    .map(|_| ())
    .map_err(|refusal| DbError::BadData(refusal.message.to_string()))
}

/// Whether the switch is on in `data`: anything sent for it but null and false.
fn serves_its_own(data: &PgRow) -> bool {
    !matches!(
        data.get(SERVES_ITS_OWN),
        None | Some(Value::Null | Value::Bool(false))
    )
}

/// A text column, sent bare or as `{ "_type": ..., "value": ... }`.
fn text<'a>(data: &'a PgRow, column: &str) -> Option<&'a str> {
    let value = data.get(column)?;
    value.as_str().or_else(|| value.get("value")?.as_str())
}

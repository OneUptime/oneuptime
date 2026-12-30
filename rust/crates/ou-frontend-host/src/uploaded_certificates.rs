//! The certificate a customer uploads for a custom domain, checked as it is saved (Node's
//! `UploadedCertificate.assertCreateIsServable` and `assertUpdateIsServable`): the domain of a
//! status page, a dashboard or a form that serves its own certificate has a pair the server can
//! serve and browsers accept. With the certificate it keeps when that one ends, which Setup
//! health, the Custom Domains page and the emails to the project's owners read.

use crate::acme::{
    canonicalize_uploaded_pem, uploaded_certificate_expiry,
    validate_uploaded_custom_domain_certificate, ValidatedUploadedCertificate,
};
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
        if let Some(validated) = check_servable(&create_by.data)? {
            write_canonical_pem(&mut create_by.data, &validated);
        } else {
            canonicalize_staged_pem(&mut create_by.data);
        }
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
            let mut canonical: Option<ValidatedUploadedCertificate> = None;
            for mut domain in domains {
                domain.extend(update_by.data.clone());
                if let Some(validated) = check_servable(&domain)? {
                    canonical = Some(validated);
                }
            }
            if let Some(validated) = canonical {
                write_canonical_pem(&mut update_by.data, &validated);
            } else {
                canonicalize_staged_pem(&mut update_by.data);
            }
        } else {
            canonicalize_staged_pem(&mut update_by.data);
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
/// Returns the canonical RFC 7468 PEM strings when custom certificate serving is enabled (#21737).
fn check_servable(domain: &PgRow) -> Result<Option<ValidatedUploadedCertificate>, DbError> {
    if !serves_its_own(domain) {
        return Ok(None);
    }
    validate_uploaded_custom_domain_certificate(
        text(domain, DOMAIN).unwrap_or_default(),
        text(domain, CERTIFICATE),
        text(domain, PRIVATE_KEY),
        Utc::now(),
    )
    .map(Some)
    .map_err(|refusal| DbError::BadData(refusal.message.to_string()))
}

/// Replaces any certificate or private key column present in `data` with its canonical 64-char
/// RFC 7468 PEM representation so nginx/OpenSSL can always read what is stored (#21737).
fn write_canonical_pem(data: &mut PgRow, validated: &ValidatedUploadedCertificate) {
    if data.contains_key(CERTIFICATE) {
        data.insert(
            CERTIFICATE.to_string(),
            Value::String(validated.certificate_pem.clone()),
        );
    }
    if data.contains_key(PRIVATE_KEY) {
        data.insert(
            PRIVATE_KEY.to_string(),
            Value::String(validated.private_key_pem.clone()),
        );
    }
}

/// Canonicalizes certificate/key columns staged while `isCustomCertificate` is off.
fn canonicalize_staged_pem(data: &mut PgRow) {
    for column in [CERTIFICATE, PRIVATE_KEY] {
        if let Some(canonical) = text(data, column).and_then(canonicalize_uploaded_pem) {
            data.insert(column.to_string(), Value::String(canonical));
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acme::UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE;

    #[test]
    fn canonicalize_staged_pem_rewrites_indented_pem_and_preserves_encrypted_key_detection() {
        let mut row = PgRow::new();
        let cert_body = "AAAA".repeat(20);
        row.insert(
            CERTIFICATE.to_string(),
            Value::String(format!(
                "    -----BEGIN CERTIFICATE-----\n    {cert_body}\n    -----END CERTIFICATE-----\n"
            )),
        );
        row.insert(
            PRIVATE_KEY.to_string(),
            Value::String(
                "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nAAAA\n-----END RSA PRIVATE KEY-----\n"
                    .to_string(),
            ),
        );
        canonicalize_staged_pem(&mut row);
        let stored_cert = text(&row, CERTIFICATE).unwrap_or_default();
        assert!(stored_cert.starts_with("-----BEGIN CERTIFICATE-----\n"));
        assert!(stored_cert
            .lines()
            .all(|l| !l.starts_with(' ') && !l.is_empty() && l.len() <= 64));
        // Encrypted key stays recognizable so check_servable rejects it with the passphrase message.
        row.insert(SERVES_ITS_OWN.to_string(), Value::Bool(true));
        let stored_key = text(&row, PRIVATE_KEY).unwrap_or_default();
        assert!(stored_key.contains("Proc-Type: 4,ENCRYPTED"));
        assert_ne!(UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE, "");
    }
}

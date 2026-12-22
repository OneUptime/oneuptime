//! Balance adjustment, admin invoice listing, and admin invoice void routes.

use super::*;
use crate::state::CoreDomainState;
use crate::{assert_master_admin, authenticate, parse_json_object, parse_uuid, DomainError};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::SecondsFormat;
use ou_billing::BillingError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// `PUT /api/project/:id/adjust-balance` (`ProjectAPI`, #14264).
pub(crate) async fn adjust_balance(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_NOT_ENABLED_BALANCE_MESSAGE.to_string(),
        ));
    }

    let data = data_object(&payload);
    let balance_type = data
        .get("balanceType")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "SmsOrCall" | "AI"))
        .ok_or_else(|| {
            DomainError::BadData("Balance type must be one of: SmsOrCall, AI".to_string())
        })?;

    let adjustment_type = data
        .get("adjustmentType")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "Add" | "Deduct" | "Set"))
        .ok_or_else(|| {
            DomainError::BadData("Adjustment type must be one of: Add, Deduct, Set".to_string())
        })?;

    let amount_usd = match data.get("amountInUSD") {
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| DomainError::BadData("Amount is not a valid number".to_string()))?,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(DomainError::BadData(
                    "Amount is not a valid number".to_string(),
                ));
            }
            trimmed
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| DomainError::BadData("Amount is not a valid number".to_string()))?
        }
        _ => {
            return Err(DomainError::BadData(
                "Amount is not a valid number".to_string(),
            ))
        }
    };

    let reason = data
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DomainError::BadData("A reason is required to adjust the balance".to_string())
        })?;

    let amount_cents = (amount_usd * 100.0).round() as i64;
    if amount_cents < 0 {
        return Err(DomainError::BadData(
            "The amount is below zero, so the balance was not changed. Enter a positive amount, and choose Deduct to take it away."
                .to_string(),
        ));
    }
    if adjustment_type != "Set" && amount_cents == 0 {
        return Err(DomainError::BadData(
            "The amount is zero, so there is nothing to add or deduct. Enter an amount above zero."
                .to_string(),
        ));
    }
    if amount_cents > MAX_BALANCE_ADJUSTMENT_IN_USD_CENTS {
        let limit = format_usd_amount_text(MAX_BALANCE_ADJUSTMENT_IN_USD_CENTS);
        return Err(DomainError::BadData(format!(
            "The balance was not changed: one adjustment can be {limit} at most. Adjust it in steps of {limit} or less."
        )));
    }

    let (previous_balance, new_balance) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let mut tx = pool
            .begin()
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let bal_col = if balance_type == "AI" {
            "aiCurrentBalanceInUSDCents"
        } else {
            "smsOrCallCurrentBalanceInUSDCents"
        };
        let prev_opt: Option<Option<i32>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{bal_col}" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE"#
        )))
        .bind(pid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let Some(prev_i32) = prev_opt else {
            return Err(DomainError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            )));
        };
        let previous_balance = i64::from(prev_i32.unwrap_or(0));
        let next_balance = match adjustment_type {
            "Add" => previous_balance
                .saturating_add(amount_cents)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
            "Deduct" => {
                let next = previous_balance.saturating_sub(amount_cents);
                if next < 0 {
                    let amt_text = format_usd_amount_text(amount_cents);
                    let bal_text = format_usd_amount_text(previous_balance);
                    return Err(DomainError::BadData(format!(
                        "The balance was not changed: {amt_text} is more than the {bal_text} the balance holds. Deduct {bal_text} or less."
                    )));
                }
                next
            }
            _ => amount_cents.clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
        };
        let reset_flags = next_balance > previous_balance;
        let next_i32 = i32::try_from(next_balance).unwrap_or(i32::MAX);
        let update_sql = if balance_type == "AI" {
            if reset_flags {
                r#"UPDATE "Project"
                   SET "aiCurrentBalanceInUSDCents" = $2,
                       "lowAiBalanceNotificationSentToOwners" = false,
                       "failedAiBalanceChargeNotificationSentToOwners" = false,
                       "notEnabledAiNotificationSentToOwners" = false,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            } else {
                r#"UPDATE "Project"
                   SET "aiCurrentBalanceInUSDCents" = $2,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
        } else if reset_flags {
            r#"UPDATE "Project"
               SET "smsOrCallCurrentBalanceInUSDCents" = $2,
                   "lowCallAndSMSBalanceNotificationSentToOwners" = false,
                   "failedCallAndSMSBalanceChargeNotificationSentToOwners" = false,
                   "notEnabledSmsOrCallNotificationSentToOwners" = false,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        } else {
            r#"UPDATE "Project"
               SET "smsOrCallCurrentBalanceInUSDCents" = $2,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        };
        sqlx::query(sqlx::AssertSqlSafe(update_sql))
            .bind(pid)
            .bind(next_i32)
            .execute(&mut *tx)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        tx.commit()
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        (previous_balance, next_balance)
    } else {
        let project = state
            .store
            .get_project(&project_id)
            .await?
            .ok_or_else(|| {
                DomainError::BadData(format!(
                    "Project {project_id} is not on this server any more, so nothing was changed or charged."
                ))
            })?;

        let previous_balance = if balance_type == "AI" {
            project.ai_balance_cents
        } else {
            project.sms_or_call_balance_cents
        };

        let new_balance = match adjustment_type {
            "Add" => previous_balance
                .saturating_add(amount_cents)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
            "Deduct" => {
                let next = previous_balance.saturating_sub(amount_cents);
                if next < 0 {
                    let amt_text = format_usd_amount_text(amount_cents);
                    let bal_text = format_usd_amount_text(previous_balance);
                    return Err(DomainError::BadData(format!(
                        "The balance was not changed: {amt_text} is more than the {bal_text} the balance holds. Deduct {bal_text} or less."
                    )));
                }
                next
            }
            _ => amount_cents,
        };

        let reset_flags = new_balance > previous_balance;
        state
            .store
            .set_project_balance_and_reset_flags(
                &project_id,
                balance_type,
                new_balance,
                reset_flags,
            )
            .await?;
        (previous_balance, new_balance)
    };

    tracing::info!(
        project_id = %project_id,
        admin_user_id = ?props.user_id,
        balance_type,
        adjustment_type,
        previous_balance_cents = previous_balance,
        new_balance_cents = new_balance,
        reason,
        "Master admin adjusted project balance"
    );

    Ok(Json(json!({
        "previousBalanceInUSDCents": previous_balance,
        "newBalanceInUSDCents": new_balance,
    })))
}

/// `GET /api/project/:id/admin-invoices` (`ProjectAPI`, #14264).
pub(crate) async fn admin_invoices(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_DISABLED_NO_INVOICES_MESSAGE.to_string(),
        ));
    }

    let project = state.store.get_project(&project_id).await?.ok_or_else(|| {
        DomainError::BadData("This project no longer exists. It may have been deleted.".to_string())
    })?;

    let Some(customer_id) = project
        .payment_provider_customer_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(Json(json!({ "invoices": [] })));
    };

    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();

    let mut invoices = provider
        .get_invoices(customer_id)
        .await
        .map_err(billing_error_to_domain)?;
    invoices.sort_by_key(|a| std::cmp::Reverse(a.invoice_date));

    let formatted: Vec<Value> = invoices
        .into_iter()
        .map(|inv| {
            let billed_for = match inv.subscription_id.as_deref() {
                Some(sub) if project.payment_provider_subscription_id.as_deref() == Some(sub) => {
                    Some("plan")
                }
                Some(sub)
                    if project.payment_provider_metered_subscription_id.as_deref() == Some(sub) =>
                {
                    Some("usage")
                }
                _ => None,
            };
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(inv.id));
            if let Some(num) = inv.invoice_number.filter(|s| !s.trim().is_empty()) {
                obj.insert("invoiceNumber".to_string(), json!(num));
            }
            obj.insert(
                "invoiceDate".to_string(),
                json!(inv
                    .invoice_date
                    .to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
            obj.insert("amount".to_string(), json!(inv.amount));
            obj.insert("currencyCode".to_string(), json!(inv.currency_code));
            obj.insert("status".to_string(), json!(inv.status));
            if !inv.downloadable_link.trim().is_empty() {
                obj.insert("downloadableLink".to_string(), json!(inv.downloadable_link));
            }
            if let Some(bf) = billed_for {
                obj.insert("billedFor".to_string(), json!(bf));
            }
            Value::Object(obj)
        })
        .collect();

    Ok(Json(json!({ "invoices": formatted })))
}

fn is_valid_provider_invoice_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 255 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `PUT /api/project/:id/admin-void-invoice` (`ProjectAPI`, #14264).
pub(crate) async fn admin_void_invoice(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_DISABLED_NO_INVOICES_MESSAGE.to_string(),
        ));
    }

    let data = data_object(&payload);
    let invoice_id = data
        .get("paymentProviderInvoiceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Invoice ID is required.".to_string()))?;

    if !is_valid_provider_invoice_id(invoice_id) {
        return Err(DomainError::BadData(
            "Invalid payment provider invoice ID.".to_string(),
        ));
    }

    let project = state.store.get_project(&project_id).await?.ok_or_else(|| {
        DomainError::BadData("This project no longer exists. It may have been deleted.".to_string())
    })?;

    let customer_id = project
        .payment_provider_customer_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_CUSTOMER_MESSAGE.to_string()))?;

    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();

    let invoice = match provider.get_invoice(customer_id, invoice_id).await {
        Ok(inv) => inv,
        Err(BillingError::StripeApi { status: 404, .. }) => {
            return Err(DomainError::BadData(
                ADMIN_INVOICE_NOT_FOUND_MESSAGE.to_string(),
            ));
        }
        Err(BillingError::BadData(ref msg))
            if msg.to_ascii_lowercase().contains("no such invoice")
                || msg.to_ascii_lowercase().contains("not found") =>
        {
            return Err(DomainError::BadData(
                ADMIN_INVOICE_NOT_FOUND_MESSAGE.to_string(),
            ));
        }
        Err(err) => return Err(billing_error_to_domain(err)),
    };

    if !invoice.customer_id.is_empty() && invoice.customer_id != customer_id {
        return Err(DomainError::BadData(
            ADMIN_INVOICE_OF_ANOTHER_PROJECT_MESSAGE.to_string(),
        ));
    }

    if !matches!(invoice.status.as_str(), "open" | "uncollectible") {
        return Err(DomainError::BadData(format!(
            "Invoice cannot be voided because its status is '{}'. Only open or uncollectible invoices can be voided.",
            invoice.status
        )));
    }

    provider
        .void_invoice(invoice_id)
        .await
        .map_err(billing_error_to_domain)?;

    state
        .store
        .update_billing_invoice_status(&project_id, invoice_id, "void")
        .await?;
    forget_invoice_list_cache(&state, &project_id).await;

    Ok(Json(json!({})))
}

//! The invoices that a project's prepaid balances are recharged with (#18233).
//!
//! - Stripe never charges one on its own (`auto_advance=false`): it is paid here and now, or it is
//!   taken back, so that nobody pays later for a recharge that failed.
//! - Its metadata names the recharge it is for. Whoever sees later that it was paid knows what to
//!   add to which balance, and one that Stripe made without an answer is found again.
//! - Each step is sent under a key of that recharge's own, so Stripe does none of them twice.
//! - A step whose answer did not come may have been done, and the invoice says so. One that is
//!   paid, or whose payment is on its way from a bank account, counts as paid; a draft is deleted
//!   and an open one voided. As long as Stripe does not say which, nobody is told that the
//!   payment failed.

use crate::billing::{BillingError, InvoiceCharge, StripeBillingProvider};
use crate::pg_billing::EmailedInvoice;
use crate::stripe_api::{
    encode_path_segment, id_of, list_data, CallError, StripeApi, StripeFailure,
};
use chrono::{DateTime, TimeDelta, Utc};
use ou_billing::{INVOICE_NOT_GENERATED, UNEXPECTED_INVOICE_DISCOUNT};
use serde_json::Value;
use std::future::Future;
use std::time::Duration;
use uuid::Uuid;

/// The metadata that names the recharge an invoice is for.
pub(crate) const RECHARGE_ID: &str = "rechargeId";

/// What is said of a recharge that was not charged because an answer did not come.
pub(crate) const NOTHING_CHARGED: &str = "The balance could not be recharged, and nothing was charged. Please try again in a few minutes.";

/// What is said of one that may have been charged.
pub(crate) const NOT_KNOWN_YET: &str = "The payment provider did not answer, so it is not known yet whether this payment went through. If it did, it is added to the balance by itself within a few minutes. Please look at the balance before you try again.";

/// How long is spent on finding out what became of an invoice, before it is left for later.
const LOOKED_UP_WITHIN: Duration = Duration::from_secs(30);

/// How often an invoice that could not be taken back is looked at: it may have been paid since.
const LOOKS: usize = 3;

/// A recharge to be charged.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PrepaidCharge<'a> {
    /// The recharge.
    pub(crate) id: Uuid,
    /// Who is charged, how much, and what the invoice says.
    pub(crate) charge: InvoiceCharge<'a>,
    /// What else the invoice's metadata says, as the form's fields (`metadata[projectId]`).
    pub(crate) metadata: &'a [(&'a str, &'a str)],
}

/// Why a recharge's invoice is not known to be paid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotPaid {
    /// What is said of it: [`BillingError::PaymentOutcomeUnknown`] while it may have been paid.
    pub(crate) why: BillingError,
    /// Whether nothing is left of it at Stripe that could still be paid.
    pub(crate) is_taken_back: bool,
}

/// What became of a recharge's invoice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Settled {
    /// This invoice is paid, or its payment is on its way from a bank account.
    Paid(EmailedInvoice),
    /// Nothing was paid that adds to a balance, and nothing is left that could be.
    TakenBack,
}

/// What a step that failed leaves at Stripe.
enum Left {
    /// Nothing.
    Nothing,
    /// An invoice that Stripe may have made, whose id nobody was told.
    Unnamed,
    /// This invoice, a draft.
    Draft(String),
    /// This invoice, which waits to be paid.
    Open(String),
    /// This invoice, which may have been paid.
    MaybePaid(String),
}

/// A step that was refused, or whose answer did not come.
struct FailedStep {
    why: BillingError,
    left: Left,
}

impl FailedStep {
    /// What `failure` leaves: `refused` when Stripe did not do the step, `unanswered` when nobody
    /// knows whether it did.
    fn of(failure: Box<StripeFailure>, refused: Left, unanswered: Left) -> Self {
        if !failure.is_write_outcome_unknown() {
            return Self {
                why: failure.into(),
                left: refused,
            };
        }
        tracing::error!(error = ?failure, "Stripe did not say whether it did a step of a balance recharge");
        Self {
            why: BillingError::ServiceUnavailable(NOTHING_CHARGED.to_string()),
            left: unanswered,
        }
    }
}

impl StripeBillingProvider {
    /// Charges a recharge to the customer's payment methods and answers its invoice, which Stripe
    /// may have settled from the customer's credit balance instead.
    ///
    /// The default method is charged first, and when it is declined the next one, three at most:
    /// nobody is there to be asked for another card, and a balance that stays empty pages nobody.
    /// An invoice that none of them pays is taken back.
    pub(crate) async fn charge_prepaid(
        &self,
        prepaid: &PrepaidCharge<'_>,
    ) -> Result<EmailedInvoice, NotPaid> {
        let api = self.api();
        let FailedStep { why, left } = match api.pay_prepaid(prepaid).await {
            Ok(invoice) => return Ok(invoice),
            Err(failed) => failed,
        };
        let is_open = matches!(left, Left::Open(_));
        let may_be_paid = matches!(left, Left::MaybePaid(_));
        let invoice_id = match left {
            Left::Draft(id) | Left::Open(id) | Left::MaybePaid(id) => id,
            Left::Nothing | Left::Unnamed => {
                return Err(NotPaid {
                    why,
                    is_taken_back: matches!(left, Left::Nothing),
                })
            }
        };
        let settled = in_time(api.settle_invoice(&invoice_id, is_open)).await;
        match settled {
            Ok(Settled::Paid(invoice)) => Ok(invoice),
            Ok(Settled::TakenBack) => Err(NotPaid {
                why,
                is_taken_back: true,
            }),
            Err(error) => {
                tracing::error!(%error, "Invoice {invoice_id} of balance recharge {} is not settled: this is done later", prepaid.id);
                let not_known = BillingError::PaymentOutcomeUnknown(NOT_KNOWN_YET.to_string());
                Err(NotPaid {
                    why: if may_be_paid { not_known } else { why },
                    is_taken_back: false,
                })
            }
        }
    }

    /// Finds out what became of a recharge begun at `started_at`, which nobody has an answer for,
    /// and takes its invoice back unless it was paid.
    pub(crate) async fn settle_prepaid(
        &self,
        id: Uuid,
        customer_id: &str,
        started_at: DateTime<Utc>,
    ) -> Result<Settled, BillingError> {
        let api = self.api();
        in_time(async {
            match api.find_prepaid(id, customer_id, started_at).await? {
                Some(invoice_id) => api.settle_invoice(&invoice_id, false).await,
                None => Ok(Settled::TakenBack),
            }
        })
        .await
    }
}

/// `settled`, unless it takes longer than whoever waits for it should.
async fn in_time(
    settled: impl Future<Output = Result<Settled, BillingError>>,
) -> Result<Settled, BillingError> {
    let too_long = |_| BillingError::ServiceUnavailable("Stripe did not say in time".to_string());
    tokio::time::timeout(LOOKED_UP_WITHIN, settled)
        .await
        .map_err(too_long)?
}

impl StripeApi<'_> {
    /// Makes the recharge's invoice, with the customer's own discounts cleared, puts its one item
    /// on it, which takes no discount either, and pays it (Node's
    /// `generateInvoiceAndChargeCustomer`).
    async fn pay_prepaid(&self, prepaid: &PrepaidCharge<'_>) -> Result<EmailedInvoice, FailedStep> {
        let customer_id = prepaid.charge.customer_id;
        let key = |step: &str| format!("recharge-{}-{step}", prepaid.id);

        let recharge_id = prepaid.id.to_string();
        let named = format!("metadata[{RECHARGE_ID}]");
        let mut params = vec![
            ("customer", customer_id),
            ("auto_advance", "false"),
            ("collection_method", "charge_automatically"),
            ("discounts", ""),
            (named.as_str(), recharge_id.as_str()),
        ];
        params.extend(prepaid.metadata);
        let created = self
            .post("/invoices", &params, Some(&key("invoice")))
            .await
            .map_err(|failure| FailedStep::of(failure, Left::Nothing, Left::Unnamed))?;
        let invoice_id = id_of(&created["id"]).ok_or_else(|| FailedStep {
            why: BillingError::Api(INVOICE_NOT_GENERATED.to_string()),
            left: Left::Unnamed,
        })?;
        let draft = || Left::Draft(invoice_id.to_string());
        let open = || Left::Open(invoice_id.to_string());
        let maybe_paid = || Left::MaybePaid(invoice_id.to_string());

        let amount_in_cents = (prepaid.charge.amount_in_usd * 100.0).round() as i64;
        let amount = amount_in_cents.to_string();
        let item = [
            ("invoice", invoice_id),
            ("amount", amount.as_str()),
            ("description", prepaid.charge.item_text),
            ("customer", customer_id),
            ("discountable", "false"),
        ];
        self.post("/invoiceitems", &item, Some(&key("item")))
            .await
            .map_err(|failure| FailedStep::of(failure, draft(), draft()))?;

        let path = format!("/invoices/{}/finalize", encode_path_segment(invoice_id));
        let finalized = self
            .post(&path, &[("auto_advance", "false")], Some(&key("finalize")))
            .await
            .map_err(|failure| FailedStep::of(failure, draft(), maybe_paid()))?;
        if invoice_total_discount_in_cents(&finalized) > 0 {
            let is_closed = matches!(finalized["status"].as_str(), Some("paid" | "void"));
            return Err(FailedStep {
                why: BillingError::Api(UNEXPECTED_INVOICE_DISCOUNT.to_string()),
                left: if is_closed { Left::Nothing } else { open() },
            });
        }
        if finalized["status"].as_str() != Some("paid") {
            self.pay_with_each_method(customer_id, invoice_id, false, Some(&key("pay")))
                .await
                .map_err(|error| match error {
                    CallError::Stripe(failure) => FailedStep::of(failure, open(), maybe_paid()),
                    CallError::Billing(why) => FailedStep { why, left: open() },
                })?;
        }
        Ok(EmailedInvoice::of(invoice_id, &finalized))
    }

    /// The invoice that Stripe made for the recharge, found by its metadata among those that the
    /// customer was made around then; none when Stripe never made one.
    async fn find_prepaid(
        &self,
        id: Uuid,
        customer_id: &str,
        started_at: DateTime<Utc>,
    ) -> Result<Option<String>, BillingError> {
        let id = id.to_string();
        // Stripe's clock and the database's need not agree.
        let from = (started_at - TimeDelta::hours(1)).timestamp().to_string();
        let until = (started_at + TimeDelta::hours(2)).timestamp().to_string();
        let around_then = [
            ("customer", customer_id),
            ("created[gte]", from.as_str()),
            ("created[lte]", until.as_str()),
            ("limit", "100"),
        ];
        let invoices = match self.read(|| self.get("/invoices", &around_then)).await {
            Ok(invoices) => invoices,
            // A customer that Stripe does not have was never charged.
            Err(CallError::Stripe(failure)) if failure.is_resource_missing() => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let invoice = list_data(&invoices)
            .iter()
            .find(|invoice| invoice["metadata"][RECHARGE_ID].as_str() == Some(id.as_str()));
        Ok(invoice.and_then(|invoice| id_of(&invoice["id"]).map(str::to_string)))
    }

    /// Finds out what became of an invoice, and takes it back unless it was paid. One that
    /// `is_open`, as far as Stripe said last, is voided without another look.
    async fn settle_invoice(
        &self,
        invoice_id: &str,
        is_open: bool,
    ) -> Result<Settled, BillingError> {
        if is_open && self.void_invoice(invoice_id).await.is_ok() {
            return Ok(Settled::TakenBack);
        }
        let path = format!("/invoices/{}", encode_path_segment(invoice_id));
        let with_payment = [("expand[]", "payment_intent")];
        let mut refused = None;
        for _ in 0..LOOKS {
            let invoice = match self.read(|| self.get(&path, &with_payment)).await {
                Ok(invoice) => invoice,
                Err(CallError::Stripe(failure)) if failure.is_resource_missing() => {
                    return Ok(Settled::TakenBack)
                }
                Err(error) => return Err(error.into()),
            };
            let taken_back = match InvoiceState::of(&invoice) {
                InvoiceState::Paid => {
                    return Ok(Settled::Paid(EmailedInvoice::of(invoice_id, &invoice)))
                }
                InvoiceState::Discounted => {
                    tracing::error!("Invoice {invoice_id} recharges a balance and is paid with a discount, which it must not have: nothing is added for it");
                    return Ok(Settled::TakenBack);
                }
                InvoiceState::Void => return Ok(Settled::TakenBack),
                InvoiceState::Unknown => break,
                InvoiceState::Draft => self.delete_draft(&path, &invoice).await,
                InvoiceState::Open => self.void_invoice(invoice_id).await,
            };
            match taken_back {
                Ok(()) => return Ok(Settled::TakenBack),
                Err(error) => refused = Some(error),
            }
        }
        let why = refused.map_or_else(|| "its state is not known".to_string(), |e| e.to_string());
        Err(BillingError::Api(format!(
            "Invoice {invoice_id} could not be taken back: {why}"
        )))
    }

    /// Deletes a draft, its items first: what is left of them would be on the next invoice that
    /// the customer gets.
    async fn delete_draft(&self, path: &str, draft: &Value) -> Result<(), BillingError> {
        let lines = list_data(&draft["lines"]).iter();
        let items: Vec<&str> = lines
            .filter_map(|line| id_of(&line["invoice_item"]))
            .collect();
        for item in items {
            let item = format!("/invoiceitems/{}", encode_path_segment(item));
            self.delete(&item, &[]).await?;
        }
        self.delete(path, &[]).await?;
        Ok(())
    }
}

/// Whether `invoice` recharges a balance: its metadata names the recharge.
pub(crate) fn is_of_a_recharge(invoice: &Value) -> bool {
    id_of(&invoice["metadata"][RECHARGE_ID]).is_some()
}

/// How far an invoice has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InvoiceState {
    /// Not finalized: nobody can pay it.
    Draft,
    /// It waits to be paid.
    Open,
    /// It is paid, or its payment is on its way from a bank account.
    Paid,
    /// It is paid, with a discount.
    Discounted,
    /// It was voided.
    Void,
    /// Stripe says nothing that is known here.
    Unknown,
}

impl InvoiceState {
    fn of(invoice: &Value) -> Self {
        let payment = invoice["payment_intent"]["status"].as_str();
        match invoice["status"].as_str() {
            Some("draft") => Self::Draft,
            Some("void") => Self::Void,
            Some("paid") if invoice_total_discount_in_cents(invoice) > 0 => Self::Discounted,
            Some("paid") => Self::Paid,
            Some("open" | "uncollectible") => match payment {
                Some("processing" | "succeeded") => Self::Paid,
                _ => Self::Open,
            },
            _ => Self::Unknown,
        }
    }
}

/// Sum of `total_discount_amounts[*].amount` on a finalized Stripe invoice
/// (`StripeBillingProvider.getInvoiceTotalDiscountInCents`).
pub(crate) fn invoice_total_discount_in_cents(invoice: &Value) -> i64 {
    invoice["total_discount_amounts"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|entry| entry["amount"].as_i64())
                .sum()
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Whoever recharges a balance does not wait for ever: Stripe is asked again later.
    #[tokio::test(start_paused = true)]
    async fn an_invoice_is_looked_up_for_half_a_minute() {
        let started = tokio::time::Instant::now();
        let never = in_time(std::future::pending()).await;
        assert!(matches!(never, Err(BillingError::ServiceUnavailable(_))));
        assert_eq!(started.elapsed(), LOOKED_UP_WITHIN);
        assert_eq!(
            in_time(async { Ok(Settled::TakenBack) }).await,
            Ok(Settled::TakenBack)
        );
    }

    #[test]
    fn an_invoice_counts_as_paid_once_its_payment_is_on_its_way() {
        let state = |status: &str, payment: Value| {
            InvoiceState::of(&json!({ "status": status, "payment_intent": payment }))
        };
        let paying = |status: &str| json!({ "status": status });
        for (status, payment, expected) in [
            ("draft", Value::Null, InvoiceState::Draft),
            ("open", Value::Null, InvoiceState::Open),
            (
                "open",
                paying("requires_payment_method"),
                InvoiceState::Open,
            ),
            ("open", paying("requires_action"), InvoiceState::Open),
            // A bank debit, which takes days.
            ("open", paying("processing"), InvoiceState::Paid),
            ("open", paying("succeeded"), InvoiceState::Paid),
            ("uncollectible", Value::Null, InvoiceState::Open),
            ("uncollectible", paying("processing"), InvoiceState::Paid),
            ("paid", Value::Null, InvoiceState::Paid),
            ("void", Value::Null, InvoiceState::Void),
            ("deleted", Value::Null, InvoiceState::Unknown),
        ] {
            assert_eq!(
                state(status, payment.clone()),
                expected,
                "{status} {payment}"
            );
        }
        assert_eq!(InvoiceState::of(&json!({})), InvoiceState::Unknown);
        let discounted = json!({ "status": "paid", "total_discount_amounts": [{ "amount": 500 }] });
        assert_eq!(InvoiceState::of(&discounted), InvoiceState::Discounted);
    }
}

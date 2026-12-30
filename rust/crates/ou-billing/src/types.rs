//! What the payment provider answers with, in Community types (Node's
//! `Common/Server/Types/Billing/BillingProvider.ts` and
//! `Common/Types/Billing/SubscriptionStatus.ts`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Subscription item descriptor (the parts of Stripe's `SubscriptionItem`
/// Node's callers read: its id, its price's id and its quantity).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionItemSpec {
    /// Stripe subscription item ID (`si_...`).
    pub item_id: String,
    /// Stripe price ID (`price_...`), empty when the item has no price.
    pub price_id: String,
    /// Current seat/unit quantity (None for metered items).
    pub quantity: Option<u64>,
}

/// Subscription snapshot returned by `BillingProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingSubscription {
    /// Stripe subscription ID (`sub_...`).
    pub id: String,
    /// Customer ID (`cus_...`).
    pub customer_id: String,
    /// Subscription status (`active`, `trialing`, `past_due`, `canceled`, etc.).
    pub status: String,
    /// Active subscription items.
    pub items: Vec<SubscriptionItemSpec>,
    /// Trial end epoch seconds if trialing.
    pub trial_end: Option<i64>,
    /// How the subscription is paid (`charge_automatically`, `send_invoice`),
    /// which tells an invoice agreement apart (Node's
    /// `PayAsYouGoBillingService.hasInvoiceAgreement`).
    #[serde(default)]
    pub collection_method: Option<String>,
}

/// Result of paying a Stripe invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoicePaymentResult {
    /// Invoice ID (`in_...`).
    pub invoice_id: String,
    /// Final invoice status (`paid`, `open`, etc.).
    pub status: String,
}

/// A standalone prepaid/top-up invoice charge against a customer's default
/// payment method (Node's `BillingProvider.generateInvoiceAndChargeCustomer`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InvoiceCharge<'a> {
    /// Payment provider customer ID (`cus_...`).
    pub customer_id: &'a str,
    /// Line item description (e.g. `"AI Balance Recharge"`).
    pub item_text: &'a str,
    /// Amount to charge in US dollars.
    pub amount_in_usd: f64,
}

/// Which prepaid balance a recharge tops up (Node's `ProjectBalanceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MarketplaceBalanceType {
    /// AI credit balance (`"AI"`).
    Ai,
    /// SMS/Call/WhatsApp/Telegram notification balance (`"SmsOrCall"`).
    SmsOrCall,
}

impl MarketplaceBalanceType {
    /// Node's stored wire string (`ProjectBalanceType`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ai => "AI",
            Self::SmsOrCall => "SmsOrCall",
        }
    }
}

/// The name a cloud marketplace goes by, from the word stored for it in
/// `Project.billingMarketplace` (Node's `CloudMarketplaceUtil.getDisplayName`);
/// a word that is none of the four is answered as it is.
pub fn cloud_marketplace_display_name(marketplace: &str) -> &str {
    match marketplace.trim() {
        "AWS" => "AWS Marketplace",
        "Azure" => "Microsoft Marketplace",
        "GoogleCloud" => "Google Cloud Marketplace",
        "Vercel" => "Vercel Marketplace",
        other => other,
    }
}

/// A cloud marketplace balance top-up recorded against an active marketplace purchase
/// (Node's `MarketplaceChargeService.recordBalanceRecharge`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarketplaceBalanceRecharge<'a> {
    /// Project UUID string.
    pub project_id: &'a str,
    /// Which prepaid balance is being topped up.
    pub balance_type: MarketplaceBalanceType,
    /// Amount in US dollars (must be finite and > 0).
    pub amount_in_usd: f64,
    /// Whether triggered by Auto Recharge rather than manually.
    pub is_automatic: bool,
}

/// State of a Stripe `PaymentIntent` returned by `get_payment_intent`
/// (Node's `PaymentIntentState`, used by `POST /api/billing-invoices/pay`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentIntentState {
    /// PaymentIntent ID (`pi_...`).
    pub id: String,
    /// Status (`requires_action`, `requires_confirmation`, `processing`, `succeeded`, `requires_payment_method`, etc.).
    pub status: String,
    /// Client secret for Stripe.js confirmation when status needs customer action.
    pub client_secret: Option<String>,
    /// Attached payment method ID, if any.
    pub payment_method_id: Option<String>,
    /// Last payment error message reported by Stripe, if any.
    pub last_payment_error_message: Option<String>,
}

impl fmt::Debug for PaymentIntentState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaymentIntentState")
            .field("id", &self.id)
            .field("status", &self.status)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("payment_method_id", &self.payment_method_id)
            .field(
                "last_payment_error_message",
                &self.last_payment_error_message,
            )
            .finish()
    }
}

/// A payment method a customer holds (Node's `PaymentMethod`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentMethod {
    /// The provider's id for it (`pm_...`).
    pub id: String,
    /// What it is: a card's brand (`visa`, or `Card`), or `UK Bank Account`,
    /// `US Bank Account` or `EU Bank Account` (Node's `type`).
    pub payment_method_type: String,
    /// The last four digits of its number, or `xxxx`.
    pub last4_digits: String,
    /// Whether the customer's invoices are charged to it first.
    pub is_default: bool,
}

/// An invoice, as the provider lists it (Node's `Invoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invoice {
    /// The provider's id for it (`in_...`).
    pub id: String,
    /// What is due, in the currency's minor unit (Stripe's `amount_due`).
    pub amount: i64,
    /// The currency's ISO code, in lower case (`usd`).
    pub currency_code: String,
    /// The subscription it bills, when it bills one.
    pub subscription_id: Option<String>,
    /// The provider's status (`draft`, `open`, `paid`, `uncollectible`,
    /// `void`), or `Unknown`.
    pub status: String,
    /// Where its PDF is, or empty.
    pub downloadable_link: String,
    /// The customer it bills, or empty.
    pub customer_id: String,
    /// When it was made.
    pub invoice_date: DateTime<Utc>,
    /// Its number, once it has one.
    pub invoice_number: Option<String>,
    /// The payment intent that pays it, when the call reads one (Node's
    /// `getInvoices` writes it as `paymentIntent`, so its invoices have none).
    pub payment_intent_id: Option<String>,
}

/// A subscription's status (Node's `SubscriptionStatus`): Stripe's, plus
/// `expired`, and whatever else the provider says, as it says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriptionStatus {
    /// `incomplete`.
    Incomplete,
    /// `incomplete_expired`.
    IncompleteExpired,
    /// `trialing`.
    Trialing,
    /// `active`.
    Active,
    /// `past_due`.
    PastDue,
    /// `canceled`.
    Canceled,
    /// `unpaid`.
    Unpaid,
    /// `expired`.
    Expired,
    /// `paused`.
    Paused,
    /// A status the list above does not name, as the provider wrote it
    /// (Node casts the provider's word to `SubscriptionStatus` unread).
    Other(String),
}

impl SubscriptionStatus {
    /// The status the provider's word names.
    pub fn from_provider(status: &str) -> Self {
        match status {
            "incomplete" => Self::Incomplete,
            "incomplete_expired" => Self::IncompleteExpired,
            "trialing" => Self::Trialing,
            "active" => Self::Active,
            "past_due" => Self::PastDue,
            "canceled" => Self::Canceled,
            "unpaid" => Self::Unpaid,
            "expired" => Self::Expired,
            "paused" => Self::Paused,
            other => Self::Other(other.to_string()),
        }
    }

    /// The word Node stores (`Project.paymentProviderSubscriptionStatus`).
    pub fn as_str(&self) -> &str {
        match self {
            Self::Incomplete => "incomplete",
            Self::IncompleteExpired => "incomplete_expired",
            Self::Trialing => "trialing",
            Self::Active => "active",
            Self::PastDue => "past_due",
            Self::Canceled => "canceled",
            Self::Unpaid => "unpaid",
            Self::Expired => "expired",
            Self::Paused => "paused",
            Self::Other(other) => other,
        }
    }

    /// Whether a project on it is served (Node's
    /// `SubscriptionStatusUtil.isSubscriptionActive` of a status it has):
    /// active, trialing and past due are.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active | Self::Trialing | Self::PastDue)
    }
}

/// Whether a project is served with `status` on a subscription
/// (`SubscriptionStatusUtil.isSubscriptionActive`): one without a
/// subscription is, and one whose payment failed is for as long as the
/// provider tries it again (`past_due`).
pub fn is_subscription_active(status: Option<&str>) -> bool {
    status.is_none_or(|status| {
        status.is_empty() || SubscriptionStatus::from_provider(status).is_active()
    })
}

/// One subscription on a page of them (Node's `SubscriptionStatusPage`'s).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionStatusEntry {
    /// The provider's id for it (`sub_...`).
    pub id: String,
    /// Its status.
    pub status: SubscriptionStatus,
}

/// A page of the provider's subscriptions, newest first (Node's
/// `SubscriptionStatusPage`, which `PaymentProvider:CheckSubscriptionStatus`
/// walks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionStatusPage {
    /// The page's subscriptions.
    pub subscriptions: Vec<SubscriptionStatusEntry>,
    /// Whether there are more after the last of them.
    pub has_more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_marketplace_is_named_as_its_own_pages_name_it() {
        for (stored, name) in [
            ("AWS", "AWS Marketplace"),
            ("Azure", "Microsoft Marketplace"),
            ("GoogleCloud", "Google Cloud Marketplace"),
            (" Vercel ", "Vercel Marketplace"),
            ("Another", "Another"),
        ] {
            assert_eq!(cloud_marketplace_display_name(stored), name);
        }
    }

    #[test]
    fn subscriptions_and_payments_are_written_in_camel_case() -> TestResult {
        let item = SubscriptionItemSpec {
            item_id: "si_1".into(),
            price_id: "price_1".into(),
            quantity: Some(3),
        };
        let subscription = BillingSubscription {
            id: "sub_1".into(),
            customer_id: "cus_1".into(),
            status: "trialing".into(),
            items: vec![item.clone()],
            trial_end: Some(1_700_000_000),
            collection_method: Some("send_invoice".into()),
        };
        let written = serde_json::to_value(&subscription)?;
        assert_eq!(
            written,
            json!({
                "id": "sub_1",
                "customerId": "cus_1",
                "status": "trialing",
                "items": [{"itemId": "si_1", "priceId": "price_1", "quantity": 3}],
                "trialEnd": 1_700_000_000,
                "collectionMethod": "send_invoice",
            })
        );
        let read: BillingSubscription = serde_json::from_value(written)?;
        assert_eq!(read, subscription.clone());
        assert!(format!("{read:?}").contains("sub_1"));
        let without_method: BillingSubscription = serde_json::from_value(json!({
            "id": "sub_2", "customerId": "cus_2", "status": "active",
            "items": [], "trialEnd": null
        }))?;
        assert_eq!(without_method.collection_method, None);
        let read_item: SubscriptionItemSpec = serde_json::from_value(json!({
            "itemId": "si_2", "priceId": "price_2", "quantity": null
        }))?;
        assert_eq!(read_item.quantity, None);
        assert_ne!(read_item, item);
        assert!(format!("{item:?}").contains("si_1"));

        let paid = InvoicePaymentResult {
            invoice_id: "in_1".into(),
            status: "paid".into(),
        };
        let written = serde_json::to_value(&paid)?;
        assert_eq!(written, json!({"invoiceId": "in_1", "status": "paid"}));
        let read: InvoicePaymentResult = serde_json::from_value(written)?;
        assert_eq!(read, paid.clone());
        assert!(format!("{read:?}").contains("in_1"));
        Ok(())
    }

    #[test]
    fn a_status_reads_and_writes_the_providers_word() {
        let words = [
            ("incomplete", SubscriptionStatus::Incomplete, false),
            (
                "incomplete_expired",
                SubscriptionStatus::IncompleteExpired,
                false,
            ),
            ("trialing", SubscriptionStatus::Trialing, true),
            ("active", SubscriptionStatus::Active, true),
            ("past_due", SubscriptionStatus::PastDue, true),
            ("canceled", SubscriptionStatus::Canceled, false),
            ("unpaid", SubscriptionStatus::Unpaid, false),
            ("expired", SubscriptionStatus::Expired, false),
            ("paused", SubscriptionStatus::Paused, false),
            (
                "on_hold",
                SubscriptionStatus::Other("on_hold".to_string()),
                false,
            ),
        ];
        for (word, status, active) in words {
            assert_eq!(SubscriptionStatus::from_provider(word), status);
            assert_eq!(status.as_str(), word);
            assert_eq!(status.is_active(), active, "{word}");
            assert_eq!(is_subscription_active(Some(word)), active, "{word}");
        }
        assert!(is_subscription_active(None));
        assert!(is_subscription_active(Some("")));
    }

    #[test]
    fn methods_invoices_and_pages_compare_by_value() {
        let method = PaymentMethod {
            id: "pm_1".into(),
            payment_method_type: "visa".into(),
            last4_digits: "4242".into(),
            is_default: true,
        };
        assert_eq!(method.clone(), method);
        assert!(format!("{method:?}").contains("4242"));
        let invoice = Invoice {
            id: "in_1".into(),
            amount: 1200,
            currency_code: "usd".into(),
            subscription_id: Some("sub_1".into()),
            status: "open".into(),
            downloadable_link: String::new(),
            customer_id: "cus_1".into(),
            invoice_date: DateTime::<Utc>::UNIX_EPOCH,
            invoice_number: None,
            payment_intent_id: None,
        };
        assert_eq!(invoice.clone(), invoice);
        assert!(format!("{invoice:?}").contains("in_1"));
        let page = SubscriptionStatusPage {
            subscriptions: vec![SubscriptionStatusEntry {
                id: "sub_1".into(),
                status: SubscriptionStatus::Active,
            }],
            has_more: false,
        };
        assert_eq!(page.clone(), page);
        assert!(format!("{page:?}").contains("sub_1"));

        assert_eq!(MarketplaceBalanceType::Ai.as_str(), "AI");
        assert_eq!(MarketplaceBalanceType::SmsOrCall.as_str(), "SmsOrCall");
        let mp_recharge = MarketplaceBalanceRecharge {
            project_id: "proj-1",
            balance_type: MarketplaceBalanceType::Ai,
            amount_in_usd: 25.0,
            is_automatic: false,
        };
        assert_eq!(mp_recharge.balance_type, MarketplaceBalanceType::Ai);
        let pi = PaymentIntentState {
            id: "pi_1".into(),
            status: "requires_action".into(),
            client_secret: Some("pi_1_secret_x".into()),
            payment_method_id: Some("pm_1".into()),
            last_payment_error_message: None,
        };
        let pi_json = serde_json::to_value(&pi).unwrap_or_default();
        assert_eq!(pi_json["clientSecret"], "pi_1_secret_x");
        assert_eq!(pi_json["paymentMethodId"], "pm_1");
        let pi_debug = format!("{pi:?}");
        assert!(pi_debug.contains("[REDACTED]"), "{pi_debug}");
        assert!(
            !pi_debug.contains("pi_1_secret_x"),
            "Debug must redact PaymentIntentState.client_secret: {pi_debug}"
        );
    }
}

//! Why a billing call failed, in the words Node's billing answers with
//! (`packages/Common/Server/Utils/Errors.ts`'s `Errors.BillingService`, and
//! the exceptions `BillingService` and the Stripe provider throw).

use std::fmt;
use thiserror::Error;

/// Node's `Errors.BillingService.BILLING_NOT_ENABLED`.
pub const BILLING_NOT_ENABLED: &str = "Billing is not enabled for this server.";
/// Node's `Errors.BillingService.CLIENT_SECRET_MISSING`.
pub const CLIENT_SECRET_MISSING: &str = "client_secret not returned by payment provider.";
/// Node's `Errors.BillingService.MIN_REQUIRED_PAYMENT_METHOD_NOT_MET`.
pub const MIN_REQUIRED_PAYMENT_METHOD_NOT_MET: &str = "There's only one payment method associated with this account. It cannot be deleted. To delete this payment method please add more payment methods to your account.";
/// Node's `Errors.BillingService.SUBSCRIPTION_ITEM_NOT_FOUND`.
pub const SUBSCRIPTION_ITEM_NOT_FOUND: &str = "Subscription item not found.";
/// Node's `Errors.BillingService.PROMO_CODE_INVALID`: a promo code the
/// provider refused without saying why.
pub const PROMO_CODE_INVALID: &str = "Invalid promo code";
/// What the Stripe provider says of a payment method another customer holds,
/// or one Stripe does not have (`assertPaymentMethodBelongsToCustomer`).
pub const PAYMENT_METHOD_NOT_OWNED: &str = "Payment method does not belong to this project";
/// Node's `Errors.BillingService.INVOICE_NOT_GENERATED`.
pub const INVOICE_NOT_GENERATED: &str = "Invoice not generated.";
/// Refusal when a prepaid top-up invoice still had a discount applied after
/// clearing customer discounts and marking the line item non-discountable (#11862).
pub const UNEXPECTED_INVOICE_DISCOUNT: &str = "A discount was unexpectedly applied to this prepaid balance invoice. The balance was not credited.";
/// What is said of a payment the provider refused without words of its own
/// (`PAYMENT_PROVIDER_REFUSED_MESSAGE`).
pub const PAYMENT_PROVIDER_REFUSED_MESSAGE: &str =
    "The payment provider did not accept this payment.";
/// What is said of a card whose holder has to confirm the payment.
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Your card requires additional authentication to complete this payment.";

/// Why a billing call failed.
#[derive(Error, Clone, PartialEq, Eq)]
pub enum BillingError {
    /// No payment provider: the Community Edition, or billing off. Node's
    /// `BillingService` throws `BadDataException(BILLING_NOT_ENABLED)`.
    #[error("Billing is not enabled for this server.")]
    NotEnabled,
    /// Node's `BadDataException` (a 400), with its message.
    #[error("{0}")]
    BadData(String),
    /// Node's `ServiceUnavailableException` (a 503): the payment provider
    /// could not be reached, and the same request may work later.
    #[error("{0}")]
    ServiceUnavailable(String),
    /// Node's `PaymentRequiredException` (a 402): the project may not be
    /// charged for usage until it has a way to pay.
    #[error("{0}")]
    PaymentRequired(String),
    /// Node's `APIException`: the provider answered without what it owes.
    #[error("{0}")]
    Api(String),
    /// Node's `UsageWriteOutcomeUnknownException` (a 503): the provider may or
    /// may not have counted a usage record, so it must be looked up before it
    /// is written again under another key.
    #[error("{0}")]
    UsageWriteOutcomeUnknown(String),
    /// A payment whose answer did not come: the provider may or may not have charged the
    /// customer, and what it did is still found out (a 503). Nobody is told that it failed.
    #[error("{0}")]
    PaymentOutcomeUnknown(String),
    /// The provider refused a usage record: it counted nothing under the
    /// record's key, now or before. Node throws the provider's own error, which
    /// does not tell a refused record from what kept it from being written.
    #[error("stripe api error (status {status}): {message}")]
    UsageWriteRefused {
        /// HTTP status code (0 when Stripe never answered).
        status: u16,
        /// What Stripe said went wrong.
        message: String,
    },
    /// Node's `SubscriptionStatusCursorMissingError`: the subscription a page
    /// of subscriptions was to start after is gone from the provider.
    #[error("Stripe has no subscription {starting_after} to carry the pass on after.")]
    SubscriptionStatusCursorMissing {
        /// The subscription the page was to start after.
        starting_after: String,
    },
    /// Invalid configuration or input parameters.
    #[error("invalid billing input: {0}")]
    InvalidInput(String),
    /// Webhook signature verification failed or timestamp outside tolerance.
    #[error("invalid webhook signature: {0}")]
    InvalidWebhookSignature(String),
    /// Invoice payment requires customer SCA authentication (`3DS` / `requires_action`).
    /// The message never carries the client secret: errors end up in logs.
    #[error("invoice requires customer authentication")]
    RequiresAction {
        /// Optional Stripe PaymentIntent client secret for customer SCA completion,
        /// for the cardholder's browser only.
        payment_intent_client_secret: Option<String>,
    },
    /// A refusal from Stripe the call hands on as Stripe gave it (stripe-node's
    /// `StripeError`, which Node's calls throw when they do not translate it).
    #[error("stripe api error (status {status}): {message}")]
    StripeApi {
        /// HTTP status code (0 when Stripe never answered).
        status: u16,
        /// What Stripe said went wrong, never its whole answer.
        message: String,
    },
}

impl BillingError {
    /// How Node answers this error when a route lets it through: the status,
    /// and the message the answer shows. `None` for an error Node does not
    /// explain: stripe-node's own errors, and others that are not one of
    /// OneUptime's exceptions, reach Node's error handler as a plain `Error`,
    /// which it answers with a 500 naming the request's reference (#6836).
    /// Node's `APIException` has no HTTP status, so it answers 500 with its
    /// message. A route that answers an error its own way (an invoice that
    /// needs the cardholder, a webhook's signature) does so before this.
    pub fn node_answer(&self) -> (u16, Option<&str>) {
        match self {
            Self::NotEnabled => (400, Some(BILLING_NOT_ENABLED)),
            Self::BadData(message) => (400, Some(message)),
            Self::PaymentRequired(message) => (402, Some(message)),
            Self::ServiceUnavailable(message)
            | Self::UsageWriteOutcomeUnknown(message)
            | Self::PaymentOutcomeUnknown(message) => (503, Some(message)),
            Self::Api(message) => (500, Some(message)),
            Self::SubscriptionStatusCursorMissing { .. }
            | Self::InvalidInput(_)
            | Self::InvalidWebhookSignature(_)
            | Self::RequiresAction { .. }
            | Self::UsageWriteRefused { .. }
            | Self::StripeApi { .. } => (500, None),
        }
    }

    /// What the person who asked for a payment is told of it (Node's
    /// `toPaymentRefusalForWhoAsked`): the provider's refusal in its words,
    /// with where to change the card, and any other error as it is.
    pub fn for_who_asked(self) -> Self {
        match self {
            Self::StripeApi { message, .. } => {
                Self::BadData(payment_not_completed_message(&message))
            }
            Self::RequiresAction { .. } => Self::BadData(payment_not_completed_message(
                AUTHENTICATION_REQUIRED_MESSAGE,
            )),
            other => other,
        }
    }
}

/// A payment the provider refused in `provider_message`, said to the person
/// who asked for it: its words, then where the payment method is changed
/// (Node's `getPaymentNotCompletedMessage`).
pub fn payment_not_completed_message(provider_message: &str) -> String {
    let words = provider_message.trim();
    let words = if words.is_empty() {
        PAYMENT_PROVIDER_REFUSED_MESSAGE
    } else {
        words
    };
    let stop = if words.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    format!("Your payment could not be completed: {words}{stop} Please update your payment method in Project Settings > Billing and Invoices > Billing and try again.")
}

/// Printing an error never shows a PaymentIntent's client secret: errors are
/// logged, and the secret completes the cardholder's payment.
impl fmt::Debug for BillingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotEnabled => f.write_str("NotEnabled"),
            Self::BadData(message) => f.debug_tuple("BadData").field(message).finish(),
            Self::ServiceUnavailable(message) => {
                f.debug_tuple("ServiceUnavailable").field(message).finish()
            }
            Self::PaymentRequired(message) => {
                f.debug_tuple("PaymentRequired").field(message).finish()
            }
            Self::Api(message) => f.debug_tuple("Api").field(message).finish(),
            Self::UsageWriteOutcomeUnknown(message) => f
                .debug_tuple("UsageWriteOutcomeUnknown")
                .field(message)
                .finish(),
            Self::PaymentOutcomeUnknown(message) => f
                .debug_tuple("PaymentOutcomeUnknown")
                .field(message)
                .finish(),
            Self::UsageWriteRefused { status, message } => f
                .debug_struct("UsageWriteRefused")
                .field("status", status)
                .field("message", message)
                .finish(),
            Self::SubscriptionStatusCursorMissing { starting_after } => f
                .debug_struct("SubscriptionStatusCursorMissing")
                .field("starting_after", starting_after)
                .finish(),
            Self::InvalidInput(detail) => f.debug_tuple("InvalidInput").field(detail).finish(),
            Self::InvalidWebhookSignature(detail) => f
                .debug_tuple("InvalidWebhookSignature")
                .field(detail)
                .finish(),
            Self::RequiresAction {
                payment_intent_client_secret,
            } => f
                .debug_struct("RequiresAction")
                .field(
                    "has_payment_intent_client_secret",
                    &payment_intent_client_secret.is_some(),
                )
                .finish_non_exhaustive(),
            Self::StripeApi { status, message } => f
                .debug_struct("StripeApi")
                .field("status", status)
                .field("message", message)
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_answered_as_node_answers_them() {
        let said = |message: &str| message.to_string();
        let answers = [
            (BillingError::NotEnabled, (400, Some(BILLING_NOT_ENABLED))),
            (
                BillingError::BadData(said("Plan is invalid.")),
                (400, Some("Plan is invalid.")),
            ),
            (
                BillingError::PaymentRequired(said("Add a card.")),
                (402, Some("Add a card.")),
            ),
            (
                BillingError::ServiceUnavailable(said("Try again.")),
                (503, Some("Try again.")),
            ),
            (
                BillingError::UsageWriteOutcomeUnknown(said("Look it up.")),
                (503, Some("Look it up.")),
            ),
            (
                BillingError::PaymentOutcomeUnknown(said("Not known yet.")),
                (503, Some("Not known yet.")),
            ),
            (
                BillingError::Api(said("No secret.")),
                (500, Some("No secret.")),
            ),
            (
                BillingError::SubscriptionStatusCursorMissing {
                    starting_after: said("sub_1"),
                },
                (500, None),
            ),
            (BillingError::InvalidInput(said("key")), (500, None)),
            (
                BillingError::InvalidWebhookSignature(said("v1")),
                (500, None),
            ),
            (
                BillingError::RequiresAction {
                    payment_intent_client_secret: None,
                },
                (500, None),
            ),
            (
                BillingError::UsageWriteRefused {
                    status: 400,
                    message: said("Quantity too large"),
                },
                (500, None),
            ),
            (
                BillingError::StripeApi {
                    status: 402,
                    message: said("Your card was declined."),
                },
                (500, None),
            ),
        ];
        for (error, answer) in answers {
            assert_eq!(error.node_answer(), answer, "{error:?}");
        }
    }

    #[test]
    fn who_asked_for_a_payment_reads_why_and_where_to_change_the_card() {
        let told = |why: &str| {
            BillingError::BadData(format!(
                "Your payment could not be completed: {why} Please update your payment method in Project Settings > Billing and Invoices > Billing and try again."
            ))
        };
        let refused = |message: &str| BillingError::StripeApi {
            status: 402,
            message: message.to_string(),
        };
        for (words, why) in [
            ("Your card was declined.", "Your card was declined."),
            (" Your card has expired ", "Your card has expired."),
            ("Declined!", "Declined!"),
            ("", PAYMENT_PROVIDER_REFUSED_MESSAGE),
        ] {
            assert_eq!(refused(words).for_who_asked(), told(why));
        }
        assert_eq!(
            BillingError::RequiresAction {
                payment_intent_client_secret: None
            }
            .for_who_asked(),
            told(AUTHENTICATION_REQUIRED_MESSAGE)
        );
        // What is not the provider's refusal is said as it is.
        for error in [
            BillingError::NotEnabled,
            BillingError::BadData("The purchase is not active.".to_string()),
            BillingError::ServiceUnavailable("Try again.".to_string()),
            BillingError::PaymentOutcomeUnknown("Not known yet.".to_string()),
        ] {
            assert_eq!(error.clone().for_who_asked(), error);
        }
    }

    #[test]
    fn errors_say_what_failed_and_never_print_the_client_secret() {
        let secret = ["pi_test_", "client", "_secret_value"].concat();
        let requires_action = BillingError::RequiresAction {
            payment_intent_client_secret: Some(secret.clone()),
        };
        assert_eq!(
            requires_action.to_string(),
            "invoice requires customer authentication"
        );
        let printed = format!("{requires_action:?}");
        assert_eq!(
            printed,
            "RequiresAction { has_payment_intent_client_secret: true, .. }"
        );
        assert!(!printed.contains(&secret));
        assert_eq!(
            format!(
                "{:?}",
                BillingError::RequiresAction {
                    payment_intent_client_secret: None
                }
            ),
            "RequiresAction { has_payment_intent_client_secret: false, .. }"
        );

        let cases = [
            (
                BillingError::NotEnabled,
                BILLING_NOT_ENABLED,
                "NotEnabled".to_string(),
            ),
            (
                BillingError::BadData(SUBSCRIPTION_ITEM_NOT_FOUND.into()),
                SUBSCRIPTION_ITEM_NOT_FOUND,
                format!("BadData({SUBSCRIPTION_ITEM_NOT_FOUND:?})"),
            ),
            (
                BillingError::ServiceUnavailable("Could not reach it.".into()),
                "Could not reach it.",
                "ServiceUnavailable(\"Could not reach it.\")".to_string(),
            ),
            (
                BillingError::PaymentRequired("Add a card.".into()),
                "Add a card.",
                "PaymentRequired(\"Add a card.\")".to_string(),
            ),
            (
                BillingError::Api(CLIENT_SECRET_MISSING.into()),
                CLIENT_SECRET_MISSING,
                format!("Api({CLIENT_SECRET_MISSING:?})"),
            ),
            (
                BillingError::UsageWriteOutcomeUnknown("Look it up.".into()),
                "Look it up.",
                "UsageWriteOutcomeUnknown(\"Look it up.\")".to_string(),
            ),
            (
                BillingError::PaymentOutcomeUnknown("Not known yet.".into()),
                "Not known yet.",
                "PaymentOutcomeUnknown(\"Not known yet.\")".to_string(),
            ),
            (
                BillingError::UsageWriteRefused {
                    status: 400,
                    message: "Quantity too large".into(),
                },
                "stripe api error (status 400): Quantity too large",
                "UsageWriteRefused { status: 400, message: \"Quantity too large\" }".to_string(),
            ),
            (
                BillingError::SubscriptionStatusCursorMissing {
                    starting_after: "sub_9".into(),
                },
                "Stripe has no subscription sub_9 to carry the pass on after.",
                "SubscriptionStatusCursorMissing { starting_after: \"sub_9\" }".to_string(),
            ),
            (
                BillingError::InvalidInput("no plan".into()),
                "invalid billing input: no plan",
                "InvalidInput(\"no plan\")".to_string(),
            ),
            (
                BillingError::InvalidWebhookSignature("stale".into()),
                "invalid webhook signature: stale",
                "InvalidWebhookSignature(\"stale\")".to_string(),
            ),
            (
                BillingError::StripeApi {
                    status: 402,
                    message: "card declined".into(),
                },
                "stripe api error (status 402): card declined",
                "StripeApi { status: 402, message: \"card declined\" }".to_string(),
            ),
        ];
        for (error, shown, printed) in cases {
            assert_eq!(error.to_string(), shown);
            assert_eq!(format!("{error:?}"), printed);
            assert_eq!(error.clone(), error);
        }
        assert_eq!(
            PAYMENT_METHOD_NOT_OWNED,
            "Payment method does not belong to this project"
        );
        assert!(MIN_REQUIRED_PAYMENT_METHOD_NOT_MET.starts_with("There's only one payment method"));
    }
}

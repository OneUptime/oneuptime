//! The Stripe calls Node's billing services make through the contract
//! (`ee/Server/Billing/StripeBillingProvider.ts`): customers, new
//! subscriptions, promo codes, payment methods, subscriptions, seats,
//! metered usage and invoices, each sending Node's requests and answering
//! Node's answers. Reads Node wraps in `readPaymentProvider` go through
//! [`StripeApi::read`], writes it wraps in `writePaymentProvider` through
//! [`StripeApi::write`], and the rest hand Stripe's refusal on as Node's do.

use crate::server::or_logged;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde_json::Value;
use std::time::Duration;

use crate::billing::{
    is_subscription_status_active, BillingError, BillingSubscription, Invoice,
    InvoicePaymentResult, MeteredPlanPrice, MeteredUsageWriteOptions, PaymentIntentState,
    PaymentMethod, SubscriptionItemSpec, SubscriptionStatus, SubscriptionStatusEntry,
    SubscriptionStatusPage, DEFAULT_STRIPE_INVOICE_FOOTER, MAX_TRIAL_LENGTH_IN_DAYS,
    RETIRED_LICENSED_METERED_PRICE_IDS, STRIPE_CANCEL_RETRY_DELAYS,
};
use crate::stripe_api::{
    encode_path_segment, id_of, list_data, CallError, StripeApi, StripeFailure,
};
use ou_auth::oidc::is_valid_email;
use ou_billing::{
    ChangePlanOutcome, ChangePlanRequest, CustomerBusinessDetails, ExtendTrialRequest,
    InvoiceCharge, MeteredPlanReportOptions, MeteredSubscription, NewCustomer, PlanSubscription,
    ResellerCouponRequest, SubscribeToMeteredPlan, SubscribeToPlan, Trial, INVOICE_NOT_GENERATED,
    MIN_REQUIRED_PAYMENT_METHOD_NOT_MET, PAYMENT_METHOD_NOT_OWNED, PROMO_CODE_INVALID,
    SUBSCRIPTION_ITEM_NOT_FOUND, UNEXPECTED_INVOICE_DISCOUNT,
};

/// Node's `Errors.BillingService.NO_PAYMENTS_METHODS`.
pub const NO_PAYMENT_METHODS_MESSAGE: &str = "Payment Method not added. Please go to Project Settings > Billing and Invoices > Billing and add a payment method.";

/// Stripe invoice fields needed to compose an `Invoice.hbs` email (`sendInvoiceByEmail`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripeInvoiceEmailDetails {
    /// Stripe invoice ID (`in_...`).
    pub id: String,
    /// Human-readable invoice number.
    pub number: Option<String>,
    /// Unix creation timestamp (seconds).
    pub created: Option<i64>,
    /// Amount due in minor currency units (cents).
    pub amount_due: i64,
    /// ISO currency code (e.g. `"usd"`).
    pub currency: String,
    /// Hosted PDF download URL.
    pub invoice_pdf: Option<String>,
    /// Invoice description, if present.
    pub description: Option<String>,
    /// Customer email recorded on the invoice.
    pub customer_email: Option<String>,
    /// Customer ID on the invoice.
    pub customer_id: Option<String>,
}

/// Outcome of creating and finalizing a standalone prepaid Stripe invoice.
pub(crate) struct FinalizedPrepaidInvoice {
    /// Stripe invoice ID (`in_...`).
    pub(crate) id: String,
    /// `true` when Stripe already marked the finalized invoice `paid` (for
    /// example, because the customer's credit balance covered the full amount
    /// during finalization), so no separate `/invoices/{id}/pay` call should be
    /// made.
    pub(crate) is_paid: bool,
}

/// The payment method types a customer's methods are listed by, in Node's
/// order (`PAYMENT_METHOD_TYPES`).
pub const PAYMENT_METHOD_TYPES: [&str; 4] = ["card", "sepa_debit", "us_bank_account", "bacs_debit"];
/// The customer metadata that keeps when its metered usage starts to be
/// billed (`METERED_BILLING_START_METADATA_KEY`).
const METERED_BILLING_START_METADATA_KEY: &str = "oneuptime_pay_as_you_go_started_at";
/// Subscription statuses that are over: their payment method is never
/// touched (`FINISHED_SUBSCRIPTION_STATUSES`).
const FINISHED_SUBSCRIPTION_STATUSES: [&str; 2] = ["canceled", "incomplete_expired"];
/// Subscription statuses Stripe refuses a payment method change in
/// (`STATUSES_REFUSING_PAYMENT_METHOD_UPDATE`).
const STATUSES_REFUSING_PAYMENT_METHOD_UPDATE: [&str; 1] = ["incomplete"];
/// The metadata of a subscription that says which one it was made in place of.
const REPLACED_SUBSCRIPTION_METADATA_KEY: &str = "replacedSubscriptionId";
/// How long a second request for the same replacement gets the first one's answer.
const SAME_REPLACEMENT_FOR_SECS: i64 = 600;
/// Ends a subscription on a last invoice, which gives back the unused part of what was paid.
const WITH_FINAL_INVOICE: [(&str, &str); 2] = [("invoice_now", "true"), ("prorate", "true")];

impl StripeApi<'_> {
    // ------------------------------------------------------------------
    // Customers and new subscriptions
    // ------------------------------------------------------------------

    /// Node's `createCustomer`.
    pub(crate) async fn create_customer(
        &self,
        customer: NewCustomer<'_>,
    ) -> Result<String, BillingError> {
        let created = self
            .post(
                "/customers",
                &[
                    ("name", customer.name),
                    ("email", customer.email),
                    ("metadata[id]", customer.id),
                    ("invoice_settings[footer]", DEFAULT_STRIPE_INVOICE_FOOTER),
                ],
                None,
            )
            .await?;
        Ok(text(&created["id"]))
    }

    /// Node's `subscribeToPlan`: the flat-fee subscription, then the metered
    /// one, with one trial, which is a trial only while it is still ahead.
    pub(crate) async fn subscribe_to_plan(
        &self,
        request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        let trial_date = match request.trial {
            Trial::None => None,
            Trial::PlansTrial => plans_trial_end(request.plan.trial_period(), Utc::now())?,
            Trial::Until(date) => Some(date),
        };
        let trial_date = trial_date.filter(|date| is_in_the_future(*date, Utc::now()));
        let price = if request.is_yearly {
            request.plan.yearly_plan_id()
        } else {
            request.plan.monthly_plan_id()
        };
        let quantity = request.quantity.to_string();
        let trial_end = trial_end(trial_date, Utc::now());
        let mut params = vec![("customer", request.customer_id)];
        if let Some(price) = price {
            params.push(("items[0][price]", price));
        }
        params.extend([
            ("items[0][quantity]", quantity.as_str()),
            ("proration_behavior", "always_invoice"),
            ("trial_end", trial_end.as_str()),
        ]);
        push_given(&mut params, "coupon", request.promo_code);
        push_given(
            &mut params,
            "default_payment_method",
            request.default_payment_method_id,
        );
        let flat_fee = self.post("/subscriptions", &params, None).await?;
        let metered = self
            .subscribe_to_metered_plan(SubscribeToMeteredPlan {
                project_id: request.project_id,
                customer_id: request.customer_id,
                server_metered_plans: request.server_metered_plans,
                trial_date,
                default_payment_method_id: request.default_payment_method_id,
                promo_code: request.promo_code,
                metadata: &[],
            })
            .await?;
        Ok(PlanSubscription {
            subscription_id: text(&flat_fee["id"]),
            metered_subscription_id: metered.metered_subscription_id,
            trial_ends_at: trial_date,
        })
    }

    /// Node's `subscribeToMeteredPlan`: one item for each metered plan with a
    /// price, and then each plan's report of the project's usage to it.
    pub(crate) async fn subscribe_to_metered_plan(
        &self,
        request: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        let prices: Vec<MeteredPlanPrice> = request
            .server_metered_plans
            .iter()
            .map(|plan| plan.price())
            .filter(MeteredPlanPrice::has_price_id)
            .collect();
        let item_keys: Vec<String> = (0..prices.len())
            .map(|at| format!("items[{at}][price]"))
            .collect();
        let metadata_keys: Vec<String> = request
            .metadata
            .iter()
            .map(|(key, _)| format!("metadata[{key}]"))
            .collect();
        let trial_end = trial_end(request.trial_date, Utc::now());
        let mut params = vec![
            ("customer", request.customer_id),
            ("proration_behavior", "always_invoice"),
        ];
        params.extend(
            item_keys
                .iter()
                .zip(&prices)
                .map(|(key, price)| (key.as_str(), price.price_id())),
        );
        params.push(("trial_end", trial_end.as_str()));
        push_given(&mut params, "coupon", request.promo_code);
        push_given(
            &mut params,
            "default_payment_method",
            request.default_payment_method_id,
        );
        params.extend(
            metadata_keys
                .iter()
                .zip(request.metadata)
                .map(|(key, (_, value))| (key.as_str(), *value)),
        );
        let replaced = request
            .metadata
            .iter()
            .find(|(key, _)| *key == REPLACED_SUBSCRIPTION_METADATA_KEY);
        let key = replaced.map(|(_, replaced_id)| replacement_key(replaced_id, Utc::now()));
        let created = self.post("/subscriptions", &params, key.as_deref()).await?;
        let metered_subscription_id = text(&created["id"]);
        for plan in request.server_metered_plans {
            let options = MeteredPlanReportOptions {
                metered_plan_subscription_id: Some(&metered_subscription_id),
                ..MeteredPlanReportOptions::default()
            };
            plan.report_quantity_to_billing_provider(request.project_id, options)
                .await?;
        }
        Ok(MeteredSubscription {
            metered_subscription_id,
            trial_ends_at: request.trial_date,
        })
    }

    /// Node's `isPromoCodeValid`: the coupon's `valid`, and any failure
    /// Node's 400 in Stripe's words.
    pub(crate) async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError> {
        let path = format!("/coupons/{}", encode_path_segment(promo_code));
        match self.get(&path, &[]).await {
            Ok(coupon) => Ok(coupon["valid"].as_bool().unwrap_or(false)),
            Err(failure) if failure.message.is_empty() => {
                Err(BillingError::BadData(PROMO_CODE_INVALID.to_string()))
            }
            Err(failure) => Err(BillingError::BadData(failure.message)),
        }
    }

    // ------------------------------------------------------------------
    // Subscriptions
    // ------------------------------------------------------------------

    /// Node's `getSubscription`, a read.
    pub(crate) async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        let path = subscription_path(subscription_id);
        let subscription = self.read(|| self.get(&path, &[])).await?;
        Ok(subscription_from(&subscription))
    }

    /// Node's `getSubscriptionStatus`.
    pub(crate) async fn get_subscription_status(
        &self,
        subscription_id: &str,
    ) -> Result<SubscriptionStatus, BillingError> {
        let subscription = self.get_subscription(subscription_id).await?;
        Ok(SubscriptionStatus::from_provider(&subscription.status))
    }

    /// Node's `getSubscriptionItems`: the subscription, read once.
    pub(crate) async fn get_subscription_items(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        let subscription = self.get(&subscription_path(subscription_id), &[]).await?;
        Ok(subscription_from(&subscription).items)
    }

    /// Node's `listSubscriptionStatuses`: `GET /subscriptions?status=all`.
    pub(crate) async fn list_subscription_statuses(
        &self,
        starting_after: Option<&str>,
        limit: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        let limit = limit.to_string();
        let mut params = vec![("status", "all"), ("limit", limit.as_str())];
        let starting_after = starting_after.filter(|after| !after.is_empty());
        if let Some(after) = starting_after {
            params.push(("starting_after", after));
        }
        let page = match self.read(|| self.get("/subscriptions", &params)).await {
            Ok(page) => page,
            Err(CallError::Stripe(failure)) if failure.is_missing_list_cursor() => {
                return Err(match starting_after {
                    Some(after) => BillingError::SubscriptionStatusCursorMissing {
                        starting_after: after.to_string(),
                    },
                    None => failure.into(),
                })
            }
            Err(error) => return Err(error.into()),
        };
        Ok(SubscriptionStatusPage {
            subscriptions: list_data(&page)
                .iter()
                .map(|subscription| SubscriptionStatusEntry {
                    id: text(&subscription["id"]),
                    status: SubscriptionStatus::from_provider(
                        subscription["status"].as_str().unwrap_or_default(),
                    ),
                })
                .collect(),
            has_more: page["has_more"].as_bool().unwrap_or(false),
        })
    }

    /// Node's `changeQuantity`: the seats go on the item on `plan_price_id`
    /// only, prorated unless the subscription is in its trial. A cancelled
    /// subscription, one already at `quantity`, and one without that item (a
    /// price set by hand) are left as they are.
    pub(crate) async fn change_quantity(
        &self,
        subscription_id: &str,
        quantity: u64,
        plan_price_id: &str,
    ) -> Result<(), BillingError> {
        let path = subscription_path(subscription_id);
        let subscription = self.get(&path, &[]).await?;
        if subscription["status"].as_str() == Some("canceled") {
            return Ok(());
        }
        let items = list_data(&subscription["items"]);
        if items.is_empty() {
            return Err(BillingError::BadData(
                SUBSCRIPTION_ITEM_NOT_FOUND.to_string(),
            ));
        }
        let on_plan = items.iter().find_map(|item| {
            id_of(&item["id"])
                .filter(|_| item["price"]["id"].as_str() == Some(plan_price_id))
                .map(|id| (id, item["quantity"].as_u64()))
        });
        let Some((item_id, seats)) = on_plan else {
            let on_subscription = items
                .iter()
                .map(|item| {
                    format!(
                        "{} x {}",
                        id_of(&item["price"]["id"]).unwrap_or("no price"),
                        item["quantity"]
                            .as_u64()
                            .map_or_else(|| "?".to_string(), |seats| seats.to_string())
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            tracing::warn!(
                subscription_id,
                plan_price_id,
                seats = quantity,
                "Seat sync skipped subscription {subscription_id}: none of its items ({on_subscription}) is on the plan price {plan_price_id}, so its price was set outside OneUptime. The project has {quantity} seats now; change the subscription by hand if its deal should follow them."
            );
            return Ok(());
        };
        if seats == Some(quantity) {
            return Ok(());
        }
        let proration = if is_trialing(&subscription, Utc::now()) {
            "none"
        } else {
            "always_invoice"
        };
        let quantity = quantity.to_string();
        self.post(
            &path,
            &[
                ("items[0][id]", item_id),
                ("items[0][quantity]", &quantity),
                ("proration_behavior", proration),
            ],
            None,
        )
        .await?;
        Ok(())
    }

    /// Node's `addOrUpdateMeteredPricingOnSubscription`: `quantity` of usage
    /// on the plan's item, which is added first when the subscription has
    /// none. A quantity above zero is charged only once the payment check
    /// passes, and the work before a write is done before each write.
    pub(crate) async fn add_or_update_metered_pricing(
        &self,
        subscription_id: &str,
        plan: &MeteredPlanPrice,
        quantity: u64,
        options: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        if !plan.has_price_id() {
            return Ok(());
        }
        let path = subscription_path(subscription_id);
        let subscription = self.read(|| self.get(&path, &[])).await?;
        if quantity > 0 {
            options
                .payment_check
                .require_metered_subscription_payment(
                    id_of(&subscription["customer"]).unwrap_or_default(),
                    options.live_authorization,
                )
                .await?;
        }
        let items = list_data(&subscription["items"]);
        let existing = items
            .iter()
            .find(|item| item["price"]["id"].as_str() == Some(plan.price_id()));
        match existing {
            Some(item) => {
                let item_id = id_of(&item["id"]).ok_or_else(|| {
                    BillingError::BadData(SUBSCRIPTION_ITEM_NOT_FOUND.to_string())
                })?;
                options.before_usage_write().await?;
                self.create_usage_record(item_id, quantity, options.idempotency_key)
                    .await?;
            }
            None => {
                options.before_usage_write().await?;
                let added = self
                    .post(
                        "/subscription_items",
                        &[
                            ("subscription", subscription_id),
                            ("price", plan.price_id()),
                        ],
                        None,
                    )
                    .await?;
                options.before_usage_write().await?;
                self.create_usage_record(
                    added["id"].as_str().unwrap_or_default(),
                    quantity,
                    options.idempotency_key,
                )
                .await?;
            }
        }
        self.remove_retired_licensed_items(&subscription, existing.is_none(), &options)
            .await;
        Ok(())
    }

    /// Node's `createUsageRecord`: a record Stripe may or may not have
    /// counted is `UsageWriteOutcomeUnknown`, to be looked up before it is
    /// written again under another key, and one it refused is
    /// `UsageWriteRefused`. What Stripe says before it looks at the key is
    /// neither: this record was not written, and one sent under the same key
    /// before may have been.
    async fn create_usage_record(
        &self,
        subscription_item_id: &str,
        quantity: u64,
        idempotency_key: Option<&str>,
    ) -> Result<(), BillingError> {
        let path = format!(
            "/subscription_items/{}/usage_records",
            encode_path_segment(subscription_item_id)
        );
        let written = self
            .post(
                &path,
                &[("quantity", &quantity.to_string())],
                idempotency_key,
            )
            .await;
        match written {
            Ok(_) => Ok(()),
            Err(failure) if failure.is_usage_write_outcome_unknown() => {
                tracing::error!(error = ?failure, "a usage record's outcome is unknown");
                let key = idempotency_key
                    .map(|key| format!(" (idempotency key {key})"))
                    .unwrap_or_default();
                Err(BillingError::UsageWriteOutcomeUnknown(format!(
                    "Stripe may or may not have counted the usage record of {quantity} for subscription item {subscription_item_id}{key}. Look the record up at Stripe before writing it again under another key. {}",
                    failure.message
                )))
            }
            Err(failure) if failure.is_before_the_key() => Err(failure.into()),
            Err(failure) => Err(BillingError::UsageWriteRefused {
                status: failure.status.unwrap_or(0),
                message: failure.message,
            }),
        }
    }

    /// Node's `removeRetiredLicensedItemsFromMeteredSubscription`: the
    /// retired flat-rate Profiles prices come off without proration, never
    /// leaving the subscription without an item. A failure is logged.
    async fn remove_retired_licensed_items(
        &self,
        subscription: &Value,
        added_new_item: bool,
        options: &MeteredUsageWriteOptions<'_>,
    ) {
        let items = list_data(&subscription["items"]);
        let mut remaining = items.len() + usize::from(added_new_item);
        let retired = items.iter().filter(|item| {
            item["price"]["id"]
                .as_str()
                .is_some_and(|price| RETIRED_LICENSED_METERED_PRICE_IDS.contains(&price))
        });
        for item in retired {
            if remaining <= 1 {
                break;
            }
            let item_id = item["id"].as_str().unwrap_or_default();
            let path = format!("/subscription_items/{}", encode_path_segment(item_id));
            let removed = match options.before_usage_write().await {
                Ok(()) => self
                    .delete(&path, &[("proration_behavior", "none")])
                    .await
                    .map_err(BillingError::from),
                Err(error) => Err(error),
            };
            match removed {
                Ok(_) => remaining -= 1,
                Err(error) => tracing::warn!(
                    "StripeBillingProvider: could not remove retired licensed item {item_id} ({}) from metered subscription {}: {error}",
                    item["price"]["id"].as_str().unwrap_or_default(),
                    subscription["id"].as_str().unwrap_or_default()
                ),
            }
        }
    }

    // ------------------------------------------------------------------
    // Payment methods
    // ------------------------------------------------------------------

    /// Node's `listPaymentMethods`, a read.
    async fn list_payment_methods(
        &self,
        customer_id: &str,
        payment_method_type: &str,
        limit: Option<&str>,
    ) -> Result<Value, CallError> {
        let mut params = vec![("customer", customer_id), ("type", payment_method_type)];
        if let Some(limit) = limit {
            params.push(("limit", limit));
        }
        self.read(|| self.get("/payment_methods", &params)).await
    }

    /// Node's `getPaymentMethods`: cards, UK, US and EU bank accounts, the
    /// customer's default first. With methods and no default, the first is
    /// made the default and the subscriptions follow it.
    pub(crate) async fn get_payment_methods(
        &self,
        customer_id: &str,
    ) -> Result<Vec<PaymentMethod>, BillingError> {
        let cards = self.list_payment_methods(customer_id, "card", None).await?;
        let sepa = self
            .list_payment_methods(customer_id, "sepa_debit", None)
            .await?;
        let us_bank = self
            .list_payment_methods(customer_id, "us_bank_account", None)
            .await?;
        let bacs = self
            .list_payment_methods(customer_id, "bacs_debit", None)
            .await?;
        let mut methods: Vec<PaymentMethod> = list_data(&cards)
            .iter()
            .map(|card| {
                payment_method(
                    card,
                    id_of(&card["card"]["brand"]).unwrap_or("Card"),
                    &card["card"],
                )
            })
            .collect();
        let accounts = [
            (&bacs, "UK Bank Account", "bacs_debit"),
            (&us_bank, "US Bank Account", "us_bank_account"),
            (&sepa, "EU Bank Account", "sepa_debit"),
        ];
        for (list, kind, details) in accounts {
            methods.extend(
                list_data(list)
                    .iter()
                    .map(|account| payment_method(account, kind, &account[details])),
            );
        }

        let customer_path = customer_path(customer_id);
        let customer = self.read(|| self.get(&customer_path, &[])).await?;
        let invoice_settings = &customer["invoice_settings"];
        if let Some(default_id) = id_of(&invoice_settings["default_payment_method"]) {
            for method in &mut methods {
                method.is_default = method.id == default_id;
            }
            // The default first: it is charged first when invoices are paid.
            methods.sort_by_key(|method| !method.is_default);
            return Ok(methods);
        }
        let first = methods
            .first_mut()
            .filter(|method| invoice_settings.is_object() && !method.id.is_empty());
        if let Some(method) = first {
            let first = method.id.clone();
            self.set_default_payment_method(customer_id, &first).await?;
            method.is_default = true;
            if let Err(error) = self
                .sync_subscription_payment_methods_with_customer_default(customer_id)
                .await
            {
                tracing::error!(
                    customer_id,
                    "Set {first} as the default payment method for customer {customer_id}, but could not sync the subscriptions' payment method: {error}"
                );
            }
        }
        Ok(methods)
    }

    /// Node's `hasPaymentMethods`: one method of any type, without reading
    /// or changing the default.
    pub(crate) async fn has_payment_methods(
        &self,
        customer_id: &str,
    ) -> Result<bool, BillingError> {
        for payment_method_type in PAYMENT_METHOD_TYPES {
            let methods = self
                .list_payment_methods(customer_id, payment_method_type, Some("1"))
                .await?;
            if !list_data(&methods).is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Node's `getMeteredBillingStartDate`: the moment stamped on the
    /// customer at its first authorized billing pass, or `now`, stamped. Never
    /// read off the subscription: signing up makes one with no payment method.
    pub(crate) async fn metered_billing_start(
        &self,
        customer_id: &str,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        let path = customer_path(customer_id);
        let customer = self.read(|| self.get(&path, &[])).await?;
        if customer["deleted"].as_bool() == Some(true) {
            return Err(BillingError::InvalidInput(
                "Customer not found.".to_string(),
            ));
        }
        let stamped = customer["metadata"][METERED_BILLING_START_METADATA_KEY]
            .as_str()
            .and_then(|stamped| DateTime::parse_from_rfc3339(stamped).ok());
        if let Some(stamped) = stamped {
            return Ok(stamped.with_timezone(&Utc));
        }
        self.post(
            &path,
            &[(
                format!("metadata[{METERED_BILLING_START_METADATA_KEY}]").as_str(),
                now.to_rfc3339_opts(SecondsFormat::Millis, true).as_str(),
            )],
            None,
        )
        .await?;
        Ok(now)
    }

    /// Node's `setDefaultPaymentMethod`, a write.
    pub(crate) async fn set_default_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.write(
            "update your default payment method",
            self.post(
                &customer_path(customer_id),
                &[(
                    "invoice_settings[default_payment_method]",
                    payment_method_id,
                )],
                None,
            ),
        )
        .await?;
        Ok(())
    }

    /// Node's `makePaymentMethodDefault`.
    pub(crate) async fn make_payment_method_default(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.assert_payment_method_belongs_to_customer(customer_id, payment_method_id)
            .await?;
        self.set_default_payment_method(customer_id, payment_method_id)
            .await?;
        self.sync_subscription_payment_methods_with_customer_default(customer_id)
            .await?;
        Ok(())
    }

    /// Node's `assertPaymentMethodBelongsToCustomer`: a method Stripe does
    /// not have, or another customer holds, is refused alike.
    async fn assert_payment_method_belongs_to_customer(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        let not_owned = || BillingError::BadData(PAYMENT_METHOD_NOT_OWNED.to_string());
        if payment_method_id.is_empty() || customer_id.is_empty() {
            return Err(not_owned());
        }
        let path = format!(
            "/payment_methods/{}",
            encode_path_segment(payment_method_id)
        );
        let method = match self.read(|| self.get(&path, &[])).await {
            Ok(method) => method,
            Err(CallError::Stripe(failure)) if failure.is_resource_missing() => {
                return Err(not_owned())
            }
            Err(error) => return Err(error.into()),
        };
        match id_of(&method["customer"]) {
            Some(owner) if owner == customer_id => Ok(()),
            _ => Err(not_owned()),
        }
    }

    /// Node's `syncSubscriptionPaymentMethodsWithCustomerDefault`.
    pub(crate) async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        customer_id: &str,
    ) -> Result<Vec<String>, BillingError> {
        let customer_path = customer_path(customer_id);
        let customer = self.read(|| self.get(&customer_path, &[])).await?;
        if customer["deleted"].as_bool() == Some(true) {
            return Ok(Vec::new());
        }
        let Some(default_id) = id_of(&customer["invoice_settings"]["default_payment_method"])
        else {
            return Ok(Vec::new());
        };
        let query = [
            ("customer", customer_id),
            ("status", "all"),
            ("limit", "100"),
        ];
        let subscriptions = self.read(|| self.get("/subscriptions", &query)).await?;
        let mut updated = Vec::new();
        for subscription in list_data(&subscriptions) {
            let status = subscription["status"].as_str().unwrap_or_default();
            if FINISHED_SUBSCRIPTION_STATUSES.contains(&status) {
                continue;
            }
            let id = subscription["id"].as_str().unwrap_or_default();
            let stale_pin = id_of(&subscription["default_payment_method"])
                .is_some_and(|pinned| pinned != default_id);
            let can_update = !STATUSES_REFUSING_PAYMENT_METHOD_UPDATE.contains(&status);
            let mut params = Vec::new();
            if stale_pin && can_update {
                // An empty value unsets it, so the customer's default pays.
                params.push(("default_payment_method", ""));
            }
            if stale_pin && !can_update {
                tracing::debug!(
                    "Leaving the payment method of {status} subscription {id} pinned: the payment provider refuses that update in this state"
                );
            }
            if id_of(&subscription["default_source"]).is_some() {
                params.push(("default_source", ""));
            }
            if params.is_empty() {
                continue;
            }
            self.write(
                "move automatic payments to your default card",
                self.post(&subscription_path(id), &params, None),
            )
            .await?;
            updated.push(id.to_string());
        }
        if !updated.is_empty() {
            tracing::info!(
                "Cleared stale subscription-level payment methods for customer {customer_id} on subscriptions {}",
                updated.join(", ")
            );
        }
        Ok(updated)
    }

    /// Node's `deletePaymentMethod`: the customer's last method stays. Once
    /// detached, a default is made of the first left when none is, and the
    /// subscriptions follow it; a failure there is logged.
    pub(crate) async fn delete_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.assert_payment_method_belongs_to_customer(customer_id, payment_method_id)
            .await?;
        let methods = self.get_payment_methods(customer_id).await?;
        if methods.len() == 1 {
            return Err(BillingError::BadData(
                MIN_REQUIRED_PAYMENT_METHOD_NOT_MET.to_string(),
            ));
        }
        let path = format!(
            "/payment_methods/{}/detach",
            encode_path_segment(payment_method_id)
        );
        self.post(&path, &[], None).await?;
        let remaining: Vec<&PaymentMethod> = methods
            .iter()
            .filter(|method| method.id != payment_method_id)
            .collect();
        let repaired = self.repair_default(customer_id, &remaining).await;
        if let Err(error) = repaired {
            tracing::error!(
                customer_id,
                "Detached payment method {payment_method_id} for customer {customer_id}, but could not repair the default payment method or the subscriptions' payment method: {error}"
            );
        }
        Ok(())
    }

    async fn repair_default(
        &self,
        customer_id: &str,
        remaining: &[&PaymentMethod],
    ) -> Result<(), BillingError> {
        let first_without_default = remaining
            .first()
            .filter(|_| !remaining.iter().any(|method| method.is_default));
        if let Some(first) = first_without_default {
            self.set_default_payment_method(customer_id, &first.id)
                .await?;
        }
        self.sync_subscription_payment_methods_with_customer_default(customer_id)
            .await?;
        Ok(())
    }

    /// Node's `getSetupIntentSecret`.
    pub(crate) async fn get_setup_intent_secret(
        &self,
        customer_id: &str,
    ) -> Result<String, BillingError> {
        let intent = self
            .post("/setup_intents", &[("customer", customer_id)], None)
            .await?;
        id_of(&intent["client_secret"])
            .map(str::to_string)
            .ok_or_else(|| BillingError::Api(ou_billing::CLIENT_SECRET_MISSING.to_string()))
    }

    // ------------------------------------------------------------------
    // Invoices
    // ------------------------------------------------------------------

    /// Node's `getInvoices`: one page of 100, oldest first.
    pub(crate) async fn get_invoices(
        &self,
        customer_id: &str,
    ) -> Result<Vec<Invoice>, BillingError> {
        let page = self
            .get("/invoices", &[("customer", customer_id), ("limit", "100")])
            .await?;
        let now = Utc::now();
        let mut invoices: Vec<Invoice> = list_data(&page)
            .iter()
            .map(|invoice| invoice_from(invoice, now, false))
            .collect();
        invoices.sort_by_key(|invoice| invoice.invoice_date);
        Ok(invoices)
    }

    /// Node's `getInvoice`.
    pub(crate) async fn get_invoice(&self, invoice_id: &str) -> Result<Invoice, BillingError> {
        let invoice = self
            .get(
                &format!("/invoices/{}", encode_path_segment(invoice_id)),
                &[],
            )
            .await?;
        Ok(invoice_from(&invoice, Utc::now(), true))
    }

    /// Node's `voidInvoice`.
    pub(crate) async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        let path = format!("/invoices/{}/void", encode_path_segment(invoice_id));
        self.post(&path, &[], None).await?;
        Ok(())
    }

    /// Node's `getPaymentIntent`: reads PaymentIntent state for 3DS / processing checks.
    pub(crate) async fn get_payment_intent(
        &self,
        payment_intent_id: &str,
    ) -> Result<PaymentIntentState, BillingError> {
        let path = format!(
            "/payment_intents/{}",
            encode_path_segment(payment_intent_id)
        );
        let pi = self.read(|| self.get(&path, &[])).await?;
        Ok(PaymentIntentState {
            id: id_of(&pi["id"]).unwrap_or(payment_intent_id).to_string(),
            status: text(&pi["status"]),
            client_secret: id_of(&pi["client_secret"]).map(str::to_string),
            payment_method_id: id_of(&pi["payment_method"]).map(str::to_string),
            last_payment_error_message: id_of(&pi["last_payment_error"]["message"])
                .map(str::to_string),
        })
    }

    /// Node's `shouldSendInvoicesByEmail`: true when Stripe customer metadata
    /// sets `send_invoices_by_email = "true"`.
    pub(crate) async fn should_send_invoices_by_email(
        &self,
        customer_id: &str,
    ) -> Result<bool, BillingError> {
        let path = customer_path(customer_id);
        let customer = self.read(|| self.get(&path, &[])).await?;
        if customer["deleted"].as_bool() == Some(true) {
            return Ok(false);
        }
        Ok(customer["metadata"]["send_invoices_by_email"].as_str() == Some("true"))
    }

    /// Retrieves full Stripe invoice details needed to render `Invoice.hbs`.
    pub(crate) async fn get_invoice_email_details(
        &self,
        invoice_id: &str,
    ) -> Result<StripeInvoiceEmailDetails, BillingError> {
        let path = format!("/invoices/{}", encode_path_segment(invoice_id));
        let invoice = self.read(|| self.get(&path, &[])).await?;
        Ok(StripeInvoiceEmailDetails {
            id: id_of(&invoice["id"]).unwrap_or(invoice_id).to_string(),
            number: id_of(&invoice["number"]).map(str::to_string),
            created: invoice["created"].as_i64().filter(|ts| *ts != 0),
            amount_due: invoice["amount_due"].as_i64().unwrap_or(0),
            currency: id_of(&invoice["currency"]).unwrap_or("usd").to_string(),
            invoice_pdf: id_of(&invoice["invoice_pdf"]).map(str::to_string),
            description: id_of(&invoice["description"]).map(str::to_string),
            customer_email: id_of(&invoice["customer_email"]).map(str::to_string),
            customer_id: id_of(&invoice["customer"]).map(str::to_string),
        })
    }

    /// Node's `payInvoice(customerId, invoiceId, { canSurfaceAuthenticationPrompt })`:
    /// tries up to 3 customer payment methods (default first), stopping immediately
    /// on 3DS action requirements or non-card/non-method refusals.
    pub(crate) async fn pay_invoice_with_options(
        &self,
        customer_id: &str,
        invoice_id: &str,
        can_surface_authentication_prompt: bool,
    ) -> Result<InvoicePaymentResult, BillingError> {
        let methods = self.get_payment_methods(customer_id).await?;
        if methods.is_empty() {
            return Err(BillingError::BadData(
                NO_PAYMENT_METHODS_MESSAGE.to_string(),
            ));
        }
        let path = format!("/invoices/{}/pay", encode_path_segment(invoice_id));
        let mut last_error = BillingError::BadData(NO_PAYMENT_METHODS_MESSAGE.to_string());
        for method in methods.iter().take(3) {
            match self
                .post(&path, &[("payment_method", method.id.as_str())], None)
                .await
            {
                Ok(val) => {
                    return Ok(InvoicePaymentResult {
                        invoice_id: id_of(&val["id"]).unwrap_or(invoice_id).to_string(),
                        status: id_of(&val["status"]).unwrap_or("paid").to_string(),
                    });
                }
                Err(failure) => {
                    let msg = format!(
                        "Failed to pay invoice {invoice_id} with {} ending in {}: {}",
                        method.payment_method_type, method.last4_digits, failure.message
                    );
                    tracing::error!("{msg}");
                    let retryable = can_retry_with_different_payment_method(
                        &failure,
                        can_surface_authentication_prompt,
                    );
                    let err: BillingError = failure.into();
                    if !retryable {
                        return Err(err);
                    }
                    last_error = err;
                }
            }
        }
        Err(last_error)
    }

    /// Node's `generateInvoiceAndChargeCustomer`: creates an invoice with
    /// inherited customer-level coupons cleared (`discounts=""`), adds a
    /// non-discountable line item (`discountable="false"`), finalizes it, and
    /// refuses (voiding if unpaid) if any discount was still applied (#11862).
    /// Returns both the invoice ID and whether finalization already settled the
    /// invoice (`status == "paid"`, e.g. from a customer credit balance).
    pub(crate) async fn create_and_finalize_prepaid_invoice(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<FinalizedPrepaidInvoice, BillingError> {
        let created = self
            .post(
                "/invoices",
                &[
                    ("customer", charge.customer_id),
                    ("auto_advance", "true"),
                    ("collection_method", "charge_automatically"),
                    ("discounts", ""),
                ],
                None,
            )
            .await?;
        let invoice_id = id_of(&created["id"])
            .ok_or_else(|| BillingError::Api(INVOICE_NOT_GENERATED.to_string()))?;
        let amount_in_cents = (charge.amount_in_usd * 100.0).round() as i64;
        let amount_text = amount_in_cents.to_string();
        self.post(
            "/invoiceitems",
            &[
                ("invoice", invoice_id),
                ("amount", amount_text.as_str()),
                ("description", charge.item_text),
                ("customer", charge.customer_id),
                ("discountable", "false"),
            ],
            None,
        )
        .await?;
        let finalize_path = format!("/invoices/{}/finalize", encode_path_segment(invoice_id));
        let finalized = self.post(&finalize_path, &[], None).await?;
        if invoice_total_discount_in_cents(&finalized) > 0 {
            if !matches!(finalized["status"].as_str(), Some("paid" | "void")) {
                let voided = self.void_invoice(invoice_id).await;
                or_logged(voided, format_args!("Invoice {invoice_id} has a discount it must not have, and could not be voided"));
            }
            return Err(BillingError::Api(UNEXPECTED_INVOICE_DISCOUNT.to_string()));
        }
        Ok(FinalizedPrepaidInvoice {
            id: invoice_id.to_string(),
            is_paid: finalized["status"].as_str() == Some("paid"),
        })
    }

    // ------------------------------------------------------------------
    // Full plan change, reactivation, trial extension, business details, coupons
    // ------------------------------------------------------------------

    /// Node's `StripeBillingProvider.changePlan`: preserves paid seats and keeps the longer
    /// trial. Of the plan's subscription and the usage's, each on its own, one that Stripe still
    /// charges is kept, the plan's with the new price, and any other is replaced and ended
    /// (`#14483` Findings 4 & 5, #18230).
    ///
    /// Each is replaced once: where an earlier change made the replacement and got no further,
    /// so that the project does not name it yet, the project goes on with that one (#17774).
    pub(crate) async fn change_plan_full(
        &self,
        request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        let flat_sub = self
            .get(&subscription_path(request.subscription_id), &[])
            .await?;
        let customer_id = id_of(&flat_sub["customer"]).unwrap_or_default().to_string();
        self.move_to_plan(&customer_id, request, Some(flat_sub))
            .await
    }

    /// Subscribes a customer whose project a marketplace purchase paid for until it ended, so the
    /// project names no subscription here. The request's subscription IDs name the purchase in
    /// their place, and the new subscriptions keep them: asked again, as when the answer was lost,
    /// the project goes on with those that were made, and pays once.
    pub(crate) async fn subscribe_after_a_purchase(
        &self,
        customer_id: &str,
        request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        self.move_to_plan(customer_id, request, None).await
    }

    /// Has the customer subscribed to the plan asked for, on `flat_sub`, the subscription of the
    /// plan the project is on, where there is one that can take the price.
    async fn move_to_plan(
        &self,
        customer_id: &str,
        request: ChangePlanRequest<'_>,
        flat_sub: Option<Value>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        let now = Utc::now();
        let payment_methods = self.get_payment_methods(customer_id).await?;
        if payment_methods.is_empty() && request.require_payment_method {
            return Err(BillingError::BadData(
                NO_PAYMENT_METHODS_MESSAGE.to_string(),
            ));
        }

        let old_metered_id = request.metered_subscription_id.filter(|s| !s.is_empty());
        // Without a plan's subscription there is none for the usage either.
        let metered_sub = match old_metered_id.filter(|_| flat_sub.is_some()) {
            Some(mid) => self.find_subscription(mid).await?,
            None => None,
        };

        let target_price = if request.is_yearly {
            request.new_plan.yearly_plan_id()
        } else {
            request.new_plan.monthly_plan_id()
        }
        .filter(|p| !p.is_empty())
        .ok_or_else(|| BillingError::BadData("Plan ID is invalid".to_string()))?;

        let is_flat_kept = flat_sub.as_ref().is_some_and(can_take_a_price);
        let is_metered_kept =
            old_metered_id.is_none() || metered_sub.as_ref().is_some_and(is_still_charged);
        let made = if is_flat_kept && is_metered_kept {
            Vec::new()
        } else {
            self.replacements_made(customer_id, request.project_id)
                .await?
        };

        let old_trial_end = flat_sub.as_ref().and_then(subscription_trial_end);
        let made_for_flat = replacements_of(&made, request.subscription_id);
        let (own_flat, replaced_flat) =
            one_to_go_on_with(flat_sub, made_for_flat, can_take_a_price);
        let own_trial_end = own_flat.as_ref().and_then(subscription_trial_end);
        let trial_end_at_stripe = old_trial_end.max(own_trial_end);
        let end_trial_at = resolve_end_trial_at(request.end_trial_at, trial_end_at_stripe, now);

        let qty_str = request.quantity.max(1).to_string();
        let new_subscription_id = if let Some(own_flat) = own_flat {
            let proration = if end_trial_at.is_some() {
                "none"
            } else {
                "create_prorations"
            };
            let extended_trial = end_trial_at
                .filter(|target| own_trial_end.is_none_or(|cur| *target > cur))
                .map(|dt| dt.timestamp().to_string());
            let mut params = vec![
                ("items[0][id]", first_item_id(&own_flat).unwrap_or_default()),
                ("items[0][price]", target_price),
                ("items[0][quantity]", qty_str.as_str()),
                ("proration_behavior", proration),
            ];
            if let Some(ref ts) = extended_trial {
                params.push(("trial_end", ts.as_str()));
            }
            let id = id_of(&own_flat["id"]).unwrap_or(request.subscription_id);
            self.post(&subscription_path(id), &params, None).await?;
            id.to_string()
        } else {
            let trial_str = trial_end(end_trial_at, now);
            // In place of one whose first payment failed too: under the same key Stripe would
            // answer with that one again.
            let unpaid = replaced_flat.first().and_then(|left| id_of(&left["id"]));
            let key = replacement_key(unpaid.unwrap_or(request.subscription_id), now);
            let created = self
                .post(
                    "/subscriptions",
                    &[
                        ("customer", customer_id),
                        ("items[0][price]", target_price),
                        ("items[0][quantity]", qty_str.as_str()),
                        ("proration_behavior", "always_invoice"),
                        ("trial_end", trial_str.as_str()),
                        ("metadata[projectId]", request.project_id),
                        ("metadata[replacedSubscriptionId]", request.subscription_id),
                    ],
                    Some(&key),
                )
                .await?;
            text(&created["id"])
        };
        // Before anything else can fail: one that is unpaid is charged again once its invoice is
        // paid after all, and the project would pay for both.
        let mut still_open = self.end_replaced(&replaced_flat, can_take_a_price).await;

        let made_for_metered = old_metered_id.map(|mid| replacements_of(&made, mid));
        let (own_metered, replaced_metered) = one_to_go_on_with(
            metered_sub,
            made_for_metered.unwrap_or_default(),
            is_still_charged,
        );
        let new_metered_subscription_id = if let Some(own_metered) = own_metered {
            let mid = id_of(&own_metered["id"]).or(old_metered_id);
            let mid = mid.unwrap_or_default();
            let metered_trial_end = subscription_trial_end(&own_metered);
            if let Some(target) =
                end_trial_at.filter(|target| metered_trial_end.is_none_or(|cur| *target > cur))
            {
                let ts = target.timestamp().to_string();
                self.post(
                    &subscription_path(mid),
                    &[("trial_end", ts.as_str()), ("proration_behavior", "none")],
                    None,
                )
                .await?;
            }
            mid.to_string()
        } else {
            let mut metadata = vec![("projectId", request.project_id)];
            if let Some(old_id) = old_metered_id {
                metadata.push((REPLACED_SUBSCRIPTION_METADATA_KEY, old_id));
            }
            let created = self
                .subscribe_to_metered_plan(SubscribeToMeteredPlan {
                    project_id: request.project_id,
                    customer_id,
                    server_metered_plans: request.server_metered_plans,
                    trial_date: end_trial_at,
                    default_payment_method_id: None,
                    promo_code: None,
                    metadata: &metadata,
                })
                .await?;
            created.metered_subscription_id
        };

        // What was used on one that Stripe charges no more is charged to nobody.
        still_open.extend(self.end_replaced(&replaced_metered, |_| false).await);

        Ok(ChangePlanOutcome {
            subscription_id: new_subscription_id,
            metered_subscription_id: new_metered_subscription_id,
            trial_ends_at: end_trial_at,
            subscription_ids_pending_cancellation: still_open,
        })
    }

    /// A subscription a project names, or none when Stripe does not have it any more. Any other
    /// failure says nothing of it, and fails whatever it was asked for.
    async fn find_subscription(&self, id: &str) -> Result<Option<Value>, BillingError> {
        match self.get(&subscription_path(id), &[]).await {
            Ok(subscription) => Ok(Some(subscription)),
            Err(failure) if failure.is_resource_missing() => Ok(None),
            Err(failure) => Err(failure.into()),
        }
    }

    /// Ends the subscriptions that others were made in place of. Answers those that are still
    /// open: it fails nothing, as the project has to name the new ones all the same.
    async fn end_replaced(
        &self,
        replaced: &[Value],
        was_paid_ahead: fn(&Value) -> bool,
    ) -> Vec<String> {
        let mut still_open = Vec::new();
        for one in replaced {
            let id = text(&one["id"]);
            // One that was paid for beside the project's own gives back what is left of it.
            let settled: &[(&str, &str)] = if was_paid_ahead(one) {
                &WITH_FINAL_INVOICE
            } else {
                &[]
            };
            if !self.end_subscription(&id, settled).await {
                still_open.push(id);
            }
        }
        still_open
    }

    /// Ends a subscription now, tried again after one second and after three. Whether it has
    /// ended, as one has that Stripe says is gone (Node's `cancelReplacedSubscription`).
    async fn end_subscription(&self, id: &str, params: &[(&str, &str)]) -> bool {
        let path = subscription_path(id);
        let mut waits = STRIPE_CANCEL_RETRY_DELAYS.iter();
        loop {
            let Err(failure) = self.delete(&path, params).await else {
                return true;
            };
            if failure.is_subscription_gone() {
                return true;
            }
            tracing::error!(error = ?failure, "could not cancel replaced subscription {id}");
            let Some(wait) = waits.next() else {
                return false;
            };
            let wait = wait.as_secs().saturating_mul(self.retry_scale_ms);
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
    }

    /// The subscriptions that go on of those made for the project in place of others, newest
    /// first.
    async fn replacements_made(
        &self,
        customer_id: &str,
        project_id: &str,
    ) -> Result<Vec<Value>, BillingError> {
        let query = [("customer", customer_id), ("limit", "100")];
        let subscriptions = self.get("/subscriptions", &query).await?;
        let is_the_projects = |subscription: &&Value| {
            let named = subscription["metadata"]["projectId"].as_str();
            named.is_some_and(|id| id.eq_ignore_ascii_case(project_id))
                && !is_finished(subscription)
        };
        let subscriptions = list_data(&subscriptions).iter();
        Ok(subscriptions.filter(is_the_projects).cloned().collect())
    }

    /// Node's `StripeBillingProvider.extendTrial` (`#14484` Finding 5): validates all
    /// subscriptions are active first, clears accrued metered usage on non-trialing
    /// subscriptions, then moves `trial_end` with `proration_behavior = "none"` in Node's
    /// order (metered subscription first, then flat-fee subscription).
    pub(crate) async fn extend_trial_to_date(
        &self,
        request: ExtendTrialRequest<'_>,
    ) -> Result<(), BillingError> {
        if !is_in_the_future(request.trial_ends_at, request.now) {
            return Err(BillingError::BadData(
                "Trial end date must be in the future.".to_string(),
            ));
        }
        let max_end = request.now + TimeDelta::days(i64::from(MAX_TRIAL_LENGTH_IN_DAYS));
        if request.trial_ends_at > max_end {
            return Err(BillingError::BadData(format!(
                "Trial end date cannot be more than {MAX_TRIAL_LENGTH_IN_DAYS} days in the future."
            )));
        }

        let mut sub_ids: Vec<&str> = vec![request.subscription_id];
        if let Some(mid) = request.metered_subscription_id.filter(|s| !s.is_empty()) {
            sub_ids.push(mid);
        }

        let mut loaded: Vec<(&str, Value)> = Vec::with_capacity(sub_ids.len());
        for &sub_id in &sub_ids {
            let path = subscription_path(sub_id);
            let sub = self.read(|| self.get(&path, &[])).await?;
            let status = sub["status"].as_str().unwrap_or_default();
            if FINISHED_SUBSCRIPTION_STATUSES.contains(&status) {
                return Err(BillingError::BadData(
                    "Cannot extend trial on a cancelled subscription.".to_string(),
                ));
            }
            loaded.push((sub_id, sub));
        }

        // Step 1: Clear accrued usage on non-trialing metered items BEFORE moving trial_end.
        for (sub_id, sub) in &loaded {
            if is_trialing(sub, request.now) {
                continue;
            }
            let items = items_clearing_accrued_usage(sub);
            if items.is_empty() {
                continue;
            }
            let params: Vec<(&str, &str)> = items
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .chain([("proration_behavior", "none")])
                .collect();
            self.write(
                "clear the usage accrued before extending the trial",
                self.post(&subscription_path(sub_id), &params, None),
            )
            .await?;
        }

        // Steps 2 & 3: Move metered subscription first, then flat-fee subscription.
        let move_order: Vec<&str> = match request.metered_subscription_id.filter(|s| !s.is_empty())
        {
            Some(mid) => vec![mid, request.subscription_id],
            None => vec![request.subscription_id],
        };
        let trial_end_ts = request.trial_ends_at.timestamp().to_string();
        for sub_id in move_order {
            self.write(
                "extend the trial",
                self.post(
                    &subscription_path(sub_id),
                    &[
                        ("trial_end", trial_end_ts.as_str()),
                        ("proration_behavior", "none"),
                    ],
                    None,
                ),
            )
            .await?;
        }
        Ok(())
    }

    /// Node's `StripeBillingProvider.updateCustomerBusinessDetails` (`#14484` Finding 8).
    pub(crate) async fn update_customer_business_details(
        &self,
        details: CustomerBusinessDetails<'_>,
    ) -> Result<(), BillingError> {
        let lines: Vec<&str> = details
            .business_details
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let line1 = lines.first().map(|s| truncate_chars(s, 200));
        let line2 = (lines.len() > 1).then(|| truncate_chars(&lines[1..].join(", "), 200));
        let country = details
            .country_code
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|c| c.to_ascii_uppercase());

        let parsed_emails: Vec<String> = details
            .finance_accounting_email
            .unwrap_or_default()
            .split([',', ';'])
            .map(str::trim)
            .filter(|e| is_valid_email(e))
            .map(|e| e.to_ascii_lowercase())
            .collect();
        let normalized_emails = truncate_chars(&parsed_emails.join(", "), 500);
        let details_full = truncate_chars(details.business_details, 5000);

        let mut params: Vec<(&str, &str)> = vec![
            ("metadata[business_details_full]", details_full.as_str()),
            (
                "metadata[finance_accounting_email]",
                normalized_emails.as_str(),
            ),
        ];
        if let Some(send_by_email) = details.send_invoices_by_email {
            params.push((
                "metadata[send_invoices_by_email]",
                if send_by_email { "true" } else { "false" },
            ));
        }
        if let Some(first_email) = parsed_emails.first() {
            params.push(("email", first_email.as_str()));
        }
        if line1.is_none() && line2.is_none() && country.is_none() {
            params.push(("address[line1]", ""));
            params.push(("address[line2]", ""));
        } else {
            if let Some(ref l1) = line1 {
                params.push(("address[line1]", l1.as_str()));
            }
            if let Some(ref l2) = line2 {
                params.push(("address[line2]", l2.as_str()));
            }
            if let Some(ref c) = country {
                params.push(("address[country]", c.as_str()));
            }
        }
        self.post(&customer_path(details.customer_id), &params, None)
            .await?;
        Ok(())
    }

    /// Node's `StripeBillingProvider.createCoupon` for reseller plans (`#14484` Finding 10).
    pub(crate) async fn create_coupon(
        &self,
        coupon: ResellerCouponRequest<'_>,
    ) -> Result<String, BillingError> {
        let pct = coupon.percent_off.to_string();
        let max_red = coupon.max_redemptions.map(|m| m.to_string());
        let months = coupon.duration_in_months.map(|m| m.to_string());
        let mut params = vec![("name", coupon.name), ("percent_off", pct.as_str())];
        if let Some(ref m) = months {
            params.push(("duration", "repeating"));
            params.push(("duration_in_months", m.as_str()));
        } else {
            params.push(("duration", "forever"));
        }
        if let Some(ref mr) = max_red {
            params.push(("max_redemptions", mr.as_str()));
        }
        let metadata_params: Vec<(String, &str)> = coupon
            .metadata
            .iter()
            .map(|(key, value)| (format!("metadata[{key}]"), *value))
            .collect();
        for (key, value) in &metadata_params {
            params.push((key.as_str(), *value));
        }
        let created = self.post("/coupons", &params, None).await?;
        Ok(text(&created["id"]))
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Whether a subscription is over: it bills nothing more, and cannot be changed.
fn is_finished(subscription: &Value) -> bool {
    let status = subscription["status"].as_str().unwrap_or_default();
    FINISHED_SUBSCRIPTION_STATUSES.contains(&status)
}

/// The first of a subscription's items: a plan's subscription has one, with the plan's price.
fn first_item_id(subscription: &Value) -> Option<&str> {
    let items = list_data(&subscription["items"]);
    items.first().and_then(|item| id_of(&item["id"]))
}

/// Whether Stripe still charges a subscription, also one on its trial or behind with a payment.
/// One that Stripe has given up on (`unpaid`, `paused`), or whose first payment never went through
/// (`incomplete`), is there and is charged no more, whatever price it is given.
fn is_still_charged(subscription: &Value) -> bool {
    is_subscription_status_active(subscription["status"].as_str().unwrap_or_default())
}

/// Whether a plan's subscription can be given another price where it is.
fn can_take_a_price(subscription: &Value) -> bool {
    is_still_charged(subscription) && first_item_id(subscription).is_some()
}

/// Which subscription a project goes on with: `named`, the one it names, while that one `goes_on`,
/// or else the newest of `made`, those made in its place before. With it the others that are still
/// open and are to be ended, `named` last.
fn one_to_go_on_with(
    named: Option<Value>,
    mut made: Vec<Value>,
    goes_on: fn(&Value) -> bool,
) -> (Option<Value>, Vec<Value>) {
    let (own, named) = match named {
        Some(named) if goes_on(&named) => (Some(named), None),
        named => {
            let own = made.iter().position(goes_on);
            (own.map(|at| made.remove(at)), named)
        }
    };
    made.extend(named);
    made.retain(|left| !is_finished(left));
    (own, made)
}

/// Those of `made` that were made in place of `replaced_id`.
fn replacements_of(made: &[Value], replaced_id: &str) -> Vec<Value> {
    let replaces =
        |one: &&Value| one["metadata"][REPLACED_SUBSCRIPTION_METADATA_KEY] == replaced_id;
    made.iter().filter(replaces).cloned().collect()
}

/// The key a replacement is asked for with, so that two servers that replace a subscription at
/// the same moment make one. It is another after a while, as Stripe keeps a failure under it too.
fn replacement_key(replaced_id: &str, now: DateTime<Utc>) -> String {
    let period = now.timestamp() / SAME_REPLACEMENT_FOR_SECS;
    format!("replace-{replaced_id}-{period}")
}

fn subscription_trial_end(subscription: &Value) -> Option<DateTime<Utc>> {
    subscription["trial_end"]
        .as_i64()
        .filter(|&ts| ts > 0)
        .and_then(|ts| DateTime::from_timestamp(ts, 0))
}

fn resolve_end_trial_at(
    caller: Option<DateTime<Utc>>,
    subscription: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let best = match (caller, subscription) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    best.filter(|dt| is_in_the_future(*dt, now))
}

/// Node's `StripeBillingProvider.canRetryWithDifferentPaymentMethod`.
fn can_retry_with_different_payment_method(
    failure: &StripeFailure,
    can_surface_authentication_prompt: bool,
) -> bool {
    let code = failure.code.as_deref().unwrap_or_default();
    if code == "invoice_payment_intent_requires_action" {
        return false;
    }
    if can_surface_authentication_prompt && code == "authentication_required" {
        return false;
    }
    if failure.error_type == "StripeCardError" {
        return true;
    }
    code.starts_with("payment_method_") || code.starts_with("bank_account_")
}

/// Sum of `total_discount_amounts[*].amount` on a finalized Stripe invoice
/// (`StripeBillingProvider.getInvoiceTotalDiscountInCents`).
fn invoice_total_discount_in_cents(invoice: &Value) -> i64 {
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

/// Node's `getSomeDaysAfter(plan.getTrialPeriod())`: the plan's trial days
/// from `now`. A period that is not a number is no trial, as Node's `NaN`
/// date is never ahead, nor is one past the dates JavaScript has; a
/// negative one is `PositiveNumber`'s refusal.
fn plans_trial_end(
    days: Option<i64>,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, BillingError> {
    match days {
        Some(days) if days < 0 => Err(BillingError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        )),
        Some(days) => Ok(TimeDelta::try_days(days).and_then(|span| now.checked_add_signed(span))),
        None => Ok(None),
    }
}

/// `OneUptimeDate.isInTheFuture`: moment's `isAfter(now, "seconds")`, which
/// takes `date` down to its second first.
fn is_in_the_future(date: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    date.timestamp().saturating_mul(1000) > now.timestamp_millis()
}

/// A new subscription's `trial_end`: the trial's end, in seconds, while it
/// is ahead, else `now`.
fn trial_end(trial_date: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    match trial_date.filter(|date| is_in_the_future(*date, now)) {
        Some(date) => date.timestamp().to_string(),
        None => "now".to_string(),
    }
}

/// Adds `key` when `value` is given and not empty, as Node's `if (value)`.
fn push_given<'a>(params: &mut Vec<(&'a str, &'a str)>, key: &'a str, value: Option<&'a str>) {
    if let Some(value) = value.filter(|value| !value.is_empty()) {
        params.push((key, value));
    }
}

fn subscription_path(subscription_id: &str) -> String {
    format!("/subscriptions/{}", encode_path_segment(subscription_id))
}

fn customer_path(customer_id: &str) -> String {
    format!("/customers/{}", encode_path_segment(customer_id))
}

/// A string field, or empty.
fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// A Stripe subscription, as the contract gives one.
fn subscription_from(subscription: &Value) -> BillingSubscription {
    BillingSubscription {
        id: text(&subscription["id"]),
        customer_id: id_of(&subscription["customer"])
            .unwrap_or_default()
            .to_string(),
        status: text(&subscription["status"]),
        items: list_data(&subscription["items"])
            .iter()
            .map(|item| SubscriptionItemSpec {
                item_id: text(&item["id"]),
                price_id: text(&item["price"]["id"]),
                quantity: item["quantity"].as_u64(),
            })
            .collect(),
        trial_end: subscription["trial_end"].as_i64(),
        collection_method: subscription["collection_method"]
            .as_str()
            .map(str::to_string),
    }
}

/// Node's `isSubscriptionTrialing`: in its trial, or with a trial end ahead.
fn is_trialing(subscription: &Value, now: DateTime<Utc>) -> bool {
    subscription["status"].as_str() == Some("trialing")
        || subscription["trial_end"]
            .as_i64()
            .is_some_and(|end| end != 0 && end > now.timestamp())
}

/// The changes of its items that clear what `subscription` has used in its current billing period
/// (Node's `getItemsClearingAccruedUsage`): the item of each usage price is deleted with its usage,
/// and the price put back on a new one with the tax rates and the metadata the old one had. Empty
/// when it has no usage price.
fn items_clearing_accrued_usage(subscription: &Value) -> Vec<(String, String)> {
    let metered: Vec<(&str, &str, &Value)> = list_data(&subscription["items"])
        .iter()
        .filter(|item| item["price"]["recurring"]["usage_type"].as_str() == Some("metered"))
        .filter_map(|item| Some((id_of(&item["id"])?, id_of(&item["price"])?, item)))
        .collect();
    let mut changes: Vec<(String, String)> = Vec::new();
    for (n, (item_id, _, _)) in metered.iter().enumerate() {
        changes.push((format!("items[{n}][id]"), item_id.to_string()));
        changes.push((format!("items[{n}][deleted]"), "true".to_string()));
        changes.push((format!("items[{n}][clear_usage]"), "true".to_string()));
    }
    for (n, (_, price_id, item)) in (metered.len()..).zip(&metered) {
        changes.push((format!("items[{n}][price]"), price_id.to_string()));
        let tax_rates = item["tax_rates"].as_array().into_iter().flatten();
        for (m, tax_rate) in tax_rates.filter_map(id_of).enumerate() {
            changes.push((format!("items[{n}][tax_rates][{m}]"), tax_rate.to_string()));
        }
        for (key, value) in item["metadata"].as_object().into_iter().flatten() {
            changes.push((format!("items[{n}][metadata][{key}]"), text(value)));
        }
    }
    changes
}

/// A payment method, as Node's `getPaymentMethods` writes one.
fn payment_method(method: &Value, kind: &str, details: &Value) -> PaymentMethod {
    PaymentMethod {
        id: text(&method["id"]),
        payment_method_type: kind.to_string(),
        last4_digits: id_of(&details["last4"]).unwrap_or("xxxx").to_string(),
        is_default: false,
    }
}

/// An invoice, as Node's `getInvoice` writes one, and `getInvoices` without
/// its payment intent.
fn invoice_from(invoice: &Value, now: DateTime<Utc>, with_payment_intent: bool) -> Invoice {
    let present = |value: &Value| id_of(value).map(str::to_string);
    Invoice {
        id: text(&invoice["id"]),
        amount: invoice["amount_due"].as_i64().unwrap_or(0),
        currency_code: text(&invoice["currency"]),
        subscription_id: present(&invoice["subscription"]),
        status: id_of(&invoice["status"]).unwrap_or("Unknown").to_string(),
        downloadable_link: text(&invoice["invoice_pdf"]),
        customer_id: text(&invoice["customer"]),
        invoice_date: invoice["created"]
            .as_i64()
            .filter(|created| *created != 0)
            .and_then(|created| DateTime::from_timestamp(created, 0))
            .unwrap_or(now),
        invoice_number: present(&invoice["number"]),
        payment_intent_id: present(&invoice["payment_intent"]).filter(|_| with_payment_intent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(secs: i64, millis: u32) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, millis * 1_000_000).unwrap_or_default()
    }

    /// Stripe keeps a failure under the key too, so it is not the same for ever.
    #[test]
    fn a_replacement_asked_for_again_has_the_same_key_for_ten_minutes() {
        let first = at(1_700_000_400, 0);
        let key = replacement_key("sub_1", first);
        assert_eq!(replacement_key("sub_1", at(1_700_000_999, 999)), key);
        assert_ne!(replacement_key("sub_1", at(1_700_001_000, 0)), key);
        assert_ne!(replacement_key("sub_2", first), key);
    }

    #[test]
    fn a_plans_trial_runs_its_days_from_now() {
        let now = at(1_700_000_000, 250);
        assert_eq!(
            plans_trial_end(Some(14), now),
            Ok(Some(at(1_700_000_000 + 14 * 86_400, 250)))
        );
        assert_eq!(plans_trial_end(Some(0), now), Ok(Some(now)));
        assert_eq!(plans_trial_end(None, now), Ok(None));
        assert_eq!(plans_trial_end(Some(i64::MAX), now), Ok(None));
        assert_eq!(
            plans_trial_end(Some(-1), now),
            Err(BillingError::BadData(
                "positiveNumber cannot be less than 0".into()
            ))
        );
    }

    #[test]
    fn a_trial_is_ahead_only_from_the_next_second_on() {
        let now = at(1_700_000_000, 400);
        assert!(!is_in_the_future(now, now));
        // Within the same second, it is not ahead yet.
        assert!(!is_in_the_future(at(1_700_000_000, 900), now));
        assert!(is_in_the_future(at(1_700_000_001, 0), now));
        assert!(!is_in_the_future(at(1_699_999_999, 0), now));
        assert_eq!(trial_end(Some(at(1_700_000_001, 700)), now), "1700000001");
        assert_eq!(trial_end(Some(at(1_700_000_000, 900)), now), "now");
        assert_eq!(trial_end(None, now), "now");
    }

    #[test]
    fn only_a_given_value_is_sent() {
        let mut params = vec![("customer", "cus_1")];
        push_given(&mut params, "coupon", None);
        push_given(&mut params, "coupon", Some(""));
        push_given(&mut params, "default_payment_method", Some("pm_1"));
        assert_eq!(
            params,
            [("customer", "cus_1"), ("default_payment_method", "pm_1")]
        );
    }

    #[test]
    fn a_subscription_is_read_as_node_reads_it() {
        let read = subscription_from(&json!({
            "id": "sub_1",
            "customer": {"id": "cus_1"},
            "status": "past_due",
            "items": {"data": [
                {"id": "si_1", "price": {"id": "price_1"}, "quantity": 2},
                {"id": "si_2", "price": null, "quantity": null},
            ]},
            "trial_end": null,
            "collection_method": "send_invoice",
        }));
        assert_eq!(
            read,
            BillingSubscription {
                id: "sub_1".into(),
                customer_id: "cus_1".into(),
                status: "past_due".into(),
                items: vec![
                    SubscriptionItemSpec {
                        item_id: "si_1".into(),
                        price_id: "price_1".into(),
                        quantity: Some(2),
                    },
                    SubscriptionItemSpec {
                        item_id: "si_2".into(),
                        price_id: String::new(),
                        quantity: None,
                    },
                ],
                trial_end: None,
                collection_method: Some("send_invoice".into()),
            }
        );
        let bare = subscription_from(&json!({}));
        assert_eq!(bare.customer_id, "");
        assert!(bare.items.is_empty());
    }

    #[test]
    fn a_trial_is_its_status_or_an_end_ahead() {
        let now = Utc::now();
        let ahead = now.timestamp() + 60;
        let behind = now.timestamp() - 60;
        assert!(is_trialing(&json!({"status": "trialing"}), now));
        assert!(is_trialing(
            &json!({"status": "active", "trial_end": ahead}),
            now
        ));
        assert!(!is_trialing(
            &json!({"status": "active", "trial_end": behind}),
            now
        ));
        assert!(!is_trialing(
            &json!({"status": "active", "trial_end": 0}),
            now
        ));
        assert!(!is_trialing(&json!({"status": "active"}), now));
    }

    #[test]
    fn invoices_are_written_as_node_writes_them() {
        let now = Utc::now();
        let invoice = json!({
            "id": "in_1",
            "amount_due": 1999,
            "currency": "usd",
            "subscription": "sub_1",
            "status": "open",
            "invoice_pdf": "https://pay.example/in_1.pdf",
            "customer": "cus_1",
            "created": 1_700_000_000,
            "number": "A-1",
            "payment_intent": "pi_1",
        });
        let read = invoice_from(&invoice, now, true);
        assert_eq!(read.amount, 1999);
        assert_eq!(read.subscription_id.as_deref(), Some("sub_1"));
        assert_eq!(read.invoice_date.timestamp(), 1_700_000_000);
        assert_eq!(read.invoice_number.as_deref(), Some("A-1"));
        assert_eq!(read.payment_intent_id.as_deref(), Some("pi_1"));
        assert_eq!(invoice_from(&invoice, now, false).payment_intent_id, None);

        let bare = invoice_from(
            &json!({"id": "in_2", "status": "", "created": 0}),
            now,
            true,
        );
        assert_eq!(bare.status, "Unknown");
        assert_eq!(bare.invoice_date, now);
        assert_eq!(bare.customer_id, "");
        assert_eq!(bare.downloadable_link, "");
        assert_eq!(bare.subscription_id, None);
        assert_eq!(bare.invoice_number, None);
        let unreadable = invoice_from(&json!({"created": i64::MAX}), now, false);
        assert_eq!(unreadable.invoice_date, now);
    }

    #[test]
    fn a_method_without_digits_is_xxxx() {
        let method = payment_method(&json!({"id": "pm_1"}), "Card", &json!(null));
        assert_eq!(method.last4_digits, "xxxx");
        assert_eq!(method.payment_method_type, "Card");
        assert!(!method.is_default);
    }
}

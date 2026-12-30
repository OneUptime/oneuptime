use super::*;

// ============================================================================
// 4. Unified SaaS Analytics Facade & Event Emitters (`#14695`, `#15568`)
// ============================================================================

/// Inputs for `server/subscription_started` + `MarketingEventType::SubscriptionStarted`.
#[derive(Debug)]
pub struct SubscriptionStartedInput<'a> {
    /// Project ID.
    pub project_id: &'a str,
    /// Project creator's email (`Project.createdOwnerEmail`).
    pub owner_email: &'a str,
    /// Selected subscription plan.
    pub plan: &'a SubscriptionPlan,
    /// Selected payment provider plan price ID (monthly or yearly).
    pub plan_id: &'a str,
    /// Initial seat count.
    pub seats: u64,
    /// Trial end timestamp, if the plan opened on a free trial.
    pub trial_ends_at: Option<DateTime<Utc>>,
    /// Project creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Project attribution columns.
    pub attribution: &'a AttributionRow,
}

/// Facade bundling server-side PostHog capture, `MarketingEvent` queue dispatch,
/// and Google Analytics Measurement Protocol reporting.
#[derive(Debug, Clone, Default)]
pub struct SaasAnalytics {
    /// PostHog server-side capture client.
    pub product_analytics: ProductAnalyticsClient,
    /// Outbound `MarketingEvent` queue dispatcher.
    pub marketing: MarketingEventDispatcher,
    /// Google Analytics 4 Measurement Protocol client.
    pub google_analytics: GoogleAnalyticsMpClient,
    /// Whether `BILLING_ENABLED=true`.
    pub billing_enabled: bool,
    /// Whether this server runs the Enterprise Edition.
    pub is_enterprise_edition: bool,
}

impl SaasAnalytics {
    /// Reads all analytics and marketing settings from `env`.
    pub fn from_env(env: &EnvSource, is_enterprise_edition: bool) -> Self {
        let mut warnings = Vec::new();
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
        Self {
            product_analytics: ProductAnalyticsClient::from_env(env),
            marketing: MarketingEventDispatcher::from_env(env),
            google_analytics: GoogleAnalyticsMpClient::from_env(env),
            billing_enabled,
            is_enterprise_edition,
        }
    }

    /// Edition label carried on activation and test-page events (`ProjectMilestoneService.getEdition`).
    pub fn edition(&self) -> &'static str {
        if self.billing_enabled {
            "cloud"
        } else if self.is_enterprise_edition {
            "enterprise"
        } else {
            "community"
        }
    }

    /// Emits `server/user_created` + `MarketingEventType::SignUp` (`UserService.onCreateSuccess`).
    pub fn on_user_created(
        &self,
        pool: Option<&PgPool>,
        user_id: &str,
        email: &str,
        has_password: bool,
        created_at: DateTime<Utc>,
        attribution: &AttributionRow,
    ) {
        let email = email.trim();
        if email.is_empty() {
            return;
        }
        let mut props = attribution.utm_analytics_properties();
        props.insert("has_password".to_string(), Value::Bool(has_password));
        props.insert(
            "utm_url".to_string(),
            Value::String(attribution.utm_url.clone().unwrap_or_default()),
        );
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );
        props.insert(
            "first_touch".to_string(),
            Value::Object(attribution.first_touch_attribution.clone()),
        );
        self.product_analytics.capture(ProductAnalyticsEvent {
            event: "server/user_created".to_string(),
            distinct_id: email.to_string(),
            properties: props,
            deduplication_key: None,
            timestamp: None,
        });

        if let Some(pool) = pool {
            let event_id = format!("{}:{user_id}", MarketingEventType::SignUp.as_str());
            let mut data = Map::new();
            data.insert("userId".to_string(), Value::String(user_id.to_string()));
            data.insert("hasPassword".to_string(), Value::Bool(has_password));
            let event = build_marketing_event(
                MarketingEventType::SignUp,
                &event_id,
                created_at,
                Some(email),
                Some(attribution),
                data,
            );
            self.marketing
                .enqueue_in_background(pool.clone(), event_id, event);
        }
    }

    /// Emits `server/project_created` (`ProjectService.onCreateSuccess`).
    pub fn on_project_created(
        &self,
        project_id: &str,
        owner_email: &str,
        plan_name: &str,
        attribution: &AttributionRow,
    ) {
        let owner_email = owner_email.trim();
        if owner_email.is_empty() {
            return;
        }
        let mut props = attribution.utm_analytics_properties();
        props.insert(
            "project_id".to_string(),
            Value::String(project_id.to_string()),
        );
        props.insert("plan".to_string(), Value::String(plan_name.to_string()));
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );
        self.product_analytics.capture(ProductAnalyticsEvent {
            event: "server/project_created".to_string(),
            distinct_id: owner_email.to_string(),
            properties: props,
            deduplication_key: None,
            timestamp: None,
        });
    }

    /// Emits `server/subscription_started` + `MarketingEventType::SubscriptionStarted`
    /// for paid plans (`ProjectService.captureSubscriptionStartedAnalytics`).
    pub fn on_subscription_started(
        &self,
        pool: Option<&PgPool>,
        input: SubscriptionStartedInput<'_>,
    ) {
        let owner_email = input.owner_email.trim();
        if owner_email.is_empty() {
            return;
        }
        let monthly_amount_usd = plan_monthly_amount_usd(Some(input.plan), Some(input.plan_id));
        let plan_is_paid =
            input.plan.is_custom_pricing() || monthly_amount_usd.is_some_and(|amount| amount > 0);
        if !plan_is_paid {
            return;
        }
        let mut props = input.attribution.utm_analytics_properties();
        props.insert(
            "project_id".to_string(),
            Value::String(input.project_id.to_string()),
        );
        props.insert(
            "new_plan".to_string(),
            Value::String(input.plan.name().to_string()),
        );
        props.insert("seats".to_string(), json!(input.seats));
        props.insert("is_paid_conversion".to_string(), Value::Bool(true));
        props.insert(
            "has_custom_pricing".to_string(),
            Value::Bool(input.plan.is_custom_pricing()),
        );
        props.insert(
            "is_trial".to_string(),
            Value::Bool(input.trial_ends_at.is_some()),
        );
        if let Some(trial_end) = input.trial_ends_at {
            props.insert(
                "trial_ends_at".to_string(),
                Value::String(trial_end.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        props.insert(
            "click_ids".to_string(),
            Value::Object(input.attribution.click_ids.clone()),
        );
        if let Some(monthly) = monthly_amount_usd {
            props.insert("new_monthly_amount_in_usd".to_string(), json!(monthly));
            props.insert(
                "value".to_string(),
                json!(monthly.saturating_mul(i64::try_from(input.seats).unwrap_or(1))),
            );
            props.insert("currency".to_string(), Value::String("USD".to_string()));
        }

        self.product_analytics.capture(ProductAnalyticsEvent {
            event: "server/subscription_started".to_string(),
            distinct_id: owner_email.to_string(),
            properties: props.clone(),
            deduplication_key: None,
            timestamp: None,
        });

        if let Some(pool) = pool {
            let event_id = format!(
                "{}:{}",
                MarketingEventType::SubscriptionStarted.as_str(),
                input.project_id
            );
            let event = build_marketing_event(
                MarketingEventType::SubscriptionStarted,
                &event_id,
                input.created_at,
                Some(owner_email),
                Some(input.attribution),
                props,
            );
            self.marketing
                .enqueue_in_background(pool.clone(), event_id, event);
        }
    }

    /// Emits `server/subscription_plan_changed` and (for tier moves)
    /// `MarketingEventType::SubscriptionUpgraded` / `SubscriptionDowngraded`
    /// (`ProjectService.capturePlanChangeAnalytics`).
    pub async fn on_plan_changed(
        &self,
        pool: &PgPool,
        plans: &SubscriptionPlans,
        project_id: Uuid,
        from_plan_id: Option<&str>,
        to_plan_id: &str,
        seats: u64,
    ) {
        if !self.product_analytics.is_configured()
            && !self.marketing.is_configured()
            && !self.marketing.config.is_misconfigured()
        {
            return;
        }
        if from_plan_id == Some(to_plan_id) {
            return;
        }
        let Some(new_plan) = plans.by_id(to_plan_id) else {
            return;
        };
        let Ok(Some(row)) = sqlx::query(
            r#"SELECT "createdOwnerEmail",
                      "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
                      "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
                      "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        else {
            return;
        };
        let owner_email: Option<String> = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let Some(owner_email) = owner_email else {
            return;
        };
        let attribution = AttributionRow::from_sql_row(&row);
        let old_plan = from_plan_id.and_then(|id| plans.by_id(id));
        let old_monthly = plan_monthly_amount_usd(old_plan, from_plan_id);
        let new_monthly = plan_monthly_amount_usd(Some(new_plan), Some(to_plan_id));
        let old_order = old_plan.and_then(SubscriptionPlan::plan_order);
        let new_order = new_plan.plan_order();
        let is_upgrade = matches!((old_order, new_order), (Some(o), Some(n)) if n > o);
        let is_downgrade = matches!((old_order, new_order), (Some(o), Some(n)) if n < o);
        let is_interval_change = matches!((old_order, new_order), (Some(o), Some(n)) if n == o);
        let new_plan_is_paid =
            new_plan.is_custom_pricing() || new_monthly.is_some_and(|amount| amount > 0);
        let is_paid_conversion = old_monthly == Some(0) && new_plan_is_paid;

        let mut props = attribution.utm_analytics_properties();
        props.insert(
            "project_id".to_string(),
            Value::String(project_id.to_string()),
        );
        props.insert(
            "old_plan".to_string(),
            Value::String(
                old_plan
                    .map(SubscriptionPlan::name)
                    .unwrap_or_default()
                    .to_string(),
            ),
        );
        props.insert(
            "new_plan".to_string(),
            Value::String(new_plan.name().to_string()),
        );
        props.insert("seats".to_string(), json!(seats));
        props.insert("is_upgrade".to_string(), Value::Bool(is_upgrade));
        props.insert("is_downgrade".to_string(), Value::Bool(is_downgrade));
        props.insert(
            "is_interval_change".to_string(),
            Value::Bool(is_interval_change),
        );
        props.insert(
            "is_paid_conversion".to_string(),
            Value::Bool(is_paid_conversion),
        );
        props.insert(
            "has_custom_pricing".to_string(),
            Value::Bool(new_plan.is_custom_pricing()),
        );
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );
        if let Some(old_amount) = old_monthly {
            props.insert("old_monthly_amount_in_usd".to_string(), json!(old_amount));
        }
        if let Some(new_amount) = new_monthly {
            props.insert("new_monthly_amount_in_usd".to_string(), json!(new_amount));
            props.insert(
                "value".to_string(),
                json!(new_amount.saturating_mul(i64::try_from(seats).unwrap_or(1))),
            );
            props.insert("currency".to_string(), Value::String("USD".to_string()));
        }

        self.product_analytics.capture(ProductAnalyticsEvent {
            event: "server/subscription_plan_changed".to_string(),
            distinct_id: owner_email.clone(),
            properties: props.clone(),
            deduplication_key: None,
            timestamp: None,
        });

        if is_upgrade || is_downgrade {
            let event_type = if is_upgrade {
                MarketingEventType::SubscriptionUpgraded
            } else {
                MarketingEventType::SubscriptionDowngraded
            };
            let occurred_at = Utc::now();
            let event_id = format!(
                "{}:{}:{}",
                event_type.as_str(),
                project_id,
                occurred_at.to_rfc3339_opts(SecondsFormat::Millis, true)
            );
            let event = build_marketing_event(
                event_type,
                &event_id,
                occurred_at,
                Some(&owner_email),
                Some(&attribution),
                props,
            );
            self.marketing.enqueue(pool, &event_id, event).await;
        }
    }

    /// Records a project activation milestone idempotently (`ProjectMilestoneService.reach`)
    /// and emits `activation/<milestone>` to PostHog when inserted for the first time.
    pub async fn reach_milestone(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        milestone: &str,
        reached_at: DateTime<Utc>,
    ) -> bool {
        let inserted: Option<Uuid> = sqlx::query_scalar(
            r#"INSERT INTO "ProjectMilestone"
                 ("_id", "version", "projectId", "milestone", "reachedAt", "wasBackfilled", "createdAt", "updatedAt",
                   "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, false, now(), now(), 'System')
               ON CONFLICT ("projectId", "milestone") DO NOTHING
               RETURNING "_id""#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(milestone)
        .bind(reached_at)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if inserted.is_none() {
            return false;
        }
        self.capture_milestone_event(pool, project_id, milestone, reached_at)
            .await;
        true
    }

    /// Emits `activation/<milestone>` to PostHog (`ProjectMilestoneService.sendMilestoneEvent`).
    pub async fn capture_milestone_event(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        milestone: &str,
        reached_at: DateTime<Utc>,
    ) {
        if !self.product_analytics.is_configured() {
            return;
        }
        let Ok(Some(row)) = sqlx::query(
            r#"SELECT "createdAt", "planName", "createdOwnerEmail"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        else {
            return;
        };
        let owner_email: Option<String> = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let Some(owner_email) = owner_email else {
            return;
        };
        let created_at: Option<DateTime<Utc>> = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten();
        let plan_name: String = row
            .try_get::<Option<String>, _>("planName")
            .ok()
            .flatten()
            .unwrap_or_default();

        let mut props = Map::new();
        props.insert(
            "project_id".to_string(),
            Value::String(project_id.to_string()),
        );
        props.insert("plan".to_string(), Value::String(plan_name));
        props.insert(
            "edition".to_string(),
            Value::String(self.edition().to_string()),
        );
        props.insert(
            "milestone".to_string(),
            Value::String(milestone.to_string()),
        );
        if let Some(project_created_at) = created_at {
            let diff_ms =
                (reached_at.timestamp_millis() - project_created_at.timestamp_millis()).max(0);
            let secs = (diff_ms + 500) / 1000;
            props.insert("seconds_since_project_created".to_string(), json!(secs));
        }

        self.product_analytics.capture(ProductAnalyticsEvent {
            event: format!("activation/{milestone}"),
            distinct_id: owner_email,
            properties: props,
            deduplication_key: Some(format!("activation:{project_id}:{milestone}")),
            timestamp: Some(reached_at),
        });
    }

    /// Emits `test_page/sent` (`OnCallTestPageEvents.onTestPageSent`).
    pub fn on_test_page_sent(
        &self,
        pool: PgPool,
        project_id: Uuid,
        execution_log_id: String,
        sent_by_user_id: Uuid,
        kind: String,
        record_kind: String,
    ) {
        if !self.product_analytics.is_configured() {
            return;
        }
        let analytics = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            ou_runtime::requests::spawn_on(&handle, async move {
                let plan_name: String = sqlx::query_scalar(
                    r#"SELECT "planName" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .flatten()
                .unwrap_or_default();
                let mut props = Map::new();
                props.insert(
                    "project_id".to_string(),
                    Value::String(project_id.to_string()),
                );
                props.insert("plan".to_string(), Value::String(plan_name));
                props.insert(
                    "edition".to_string(),
                    Value::String(analytics.edition().to_string()),
                );
                props.insert(
                    "execution_log_id".to_string(),
                    Value::String(execution_log_id),
                );
                props.insert("kind".to_string(), Value::String(kind));
                props.insert("record_kind".to_string(), Value::String(record_kind));
                analytics.product_analytics.capture_for_user(
                    pool,
                    sent_by_user_id,
                    "test_page/sent",
                    props,
                );
            });
        }
    }

    /// Records `first_test_page_acknowledged` milestone, notes the user on the project's
    /// welcome checklist, and emits `test_page/acknowledged`
    /// (`OnCallTestPageEvents.onTestPageAcknowledged`).
    pub fn on_test_page_acknowledged(
        &self,
        pool: PgPool,
        project_id: Uuid,
        execution_log_id: String,
        acknowledged_by_user_id: Uuid,
        channel: String,
    ) {
        let analytics = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            ou_runtime::requests::spawn_on(&handle, async move {
                analytics
                    .reach_milestone(
                        &pool,
                        project_id,
                        "first_test_page_acknowledged",
                        Utc::now(),
                    )
                    .await;
                note_test_page_acknowledged_in_welcome_checklist(
                    &pool,
                    project_id,
                    acknowledged_by_user_id,
                )
                .await;
                if !analytics.product_analytics.is_configured() {
                    return;
                }
                let plan_name: String = sqlx::query_scalar(
                    r#"SELECT "planName" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .flatten()
                .unwrap_or_default();
                let mut props = Map::new();
                props.insert(
                    "project_id".to_string(),
                    Value::String(project_id.to_string()),
                );
                props.insert("plan".to_string(), Value::String(plan_name));
                props.insert(
                    "edition".to_string(),
                    Value::String(analytics.edition().to_string()),
                );
                props.insert(
                    "execution_log_id".to_string(),
                    Value::String(execution_log_id),
                );
                props.insert("channel".to_string(), Value::String(channel));
                analytics.product_analytics.capture_for_user(
                    pool,
                    acknowledged_by_user_id,
                    "test_page/acknowledged",
                    props,
                );
            });
        }
    }

    /// Reports a paid Stripe invoice (`BillingMarketingEvents.reportFirstPayment`).
    ///
    /// Emits `server/first_payment` to PostHog, enqueues `MarketingEventType::FirstPayment`
    /// onto `QueueName::MarketingEvent`, and — when this is a trial conversion and the
    /// project carries attribution — sends a GA4 Measurement Protocol `purchase` event.
    pub async fn report_billing_first_payment(
        &self,
        pool: &PgPool,
        plans: &SubscriptionPlans,
        report: &BillingInvoicePaidReport,
    ) -> bool {
        if report.invoice_id.trim().is_empty()
            || report.customer_id.trim().is_empty()
            || report.amount_paid_minor <= 0
        {
            return false;
        }
        let Ok(Some(row)) = sqlx::query(
            r#"SELECT "_id", "createdOwnerEmail", "createdByUserId", "paymentProviderPlanId",
                      "trialEndsAt", "billingMarketplace",
                      "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
                      "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
                      "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution"
               FROM "Project"
               WHERE "paymentProviderCustomerId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&report.customer_id)
        .fetch_optional(pool)
        .await
        else {
            return false;
        };
        let Ok(project_id) = row.try_get::<Uuid, _>("_id") else {
            return false;
        };
        let Some(owner_email) = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
        else {
            return false;
        };
        let plan_id = row
            .try_get::<Option<String>, _>("paymentProviderPlanId")
            .ok()
            .flatten();
        let Some(plan) = paid_plan_for_id(plans, plan_id.as_deref()) else {
            return false;
        };
        if !is_first_paid_invoice(
            &report.invoice_id,
            report.paid_at.timestamp(),
            &report.customer_paid_invoices,
        ) {
            return false;
        }

        let amount_paid = amount_in_major_units(report.amount_paid_minor, &report.currency);
        let currency = report.currency.to_ascii_uppercase();
        let trial_ends_at: Option<DateTime<Utc>> = row
            .try_get::<Option<DateTime<Utc>>, _>("trialEndsAt")
            .ok()
            .flatten();
        let is_trial_conversion = report.billing_reason.as_deref() == Some("subscription_cycle")
            && trial_ends_at.is_some_and(|ends_at| {
                (report.invoice_created - ends_at.timestamp()).abs()
                    <= TRIAL_END_INVOICE_WINDOW_SECS
            });

        let attribution = AttributionRow::from_sql_row(&row);
        let event_id = format!("{}:{project_id}", MarketingEventType::FirstPayment.as_str());

        let mut props = attribution.utm_analytics_properties();
        props.insert(
            "project_id".to_string(),
            Value::String(project_id.to_string()),
        );
        props.insert(
            "invoice_id".to_string(),
            Value::String(report.invoice_id.clone()),
        );
        props.insert("plan".to_string(), Value::String(plan.name().to_string()));
        props.insert("amount_paid".to_string(), json!(amount_paid));
        props.insert("currency".to_string(), Value::String(currency.clone()));
        props.insert("value".to_string(), json!(amount_paid));
        props.insert(
            "is_trial_conversion".to_string(),
            Value::Bool(is_trial_conversion),
        );
        props.insert(
            "has_custom_pricing".to_string(),
            Value::Bool(plan.is_custom_pricing()),
        );
        if let Some(ends_at) = trial_ends_at {
            props.insert(
                "trial_ends_at".to_string(),
                Value::String(ends_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );

        self.product_analytics.capture(ProductAnalyticsEvent {
            event: format!("server/{}", MarketingEventType::FirstPayment.as_str()),
            distinct_id: owner_email.clone(),
            properties: props.clone(),
            deduplication_key: Some(event_id.clone()),
            timestamp: Some(report.paid_at),
        });

        let event = build_marketing_event(
            MarketingEventType::FirstPayment,
            &event_id,
            report.paid_at,
            Some(&owner_email),
            Some(&attribution),
            props,
        );
        self.marketing.enqueue(pool, &event_id, event).await;

        let created_by_user_id: Option<Uuid> = row
            .try_get::<Option<Uuid>, _>("createdByUserId")
            .ok()
            .flatten();
        if is_trial_conversion {
            if let Some(uid) = created_by_user_id {
                self.google_analytics
                    .send_purchase_in_background(GoogleAnalyticsPurchase {
                        user_id: uid.to_string(),
                        transaction_id: event_id,
                        value: amount_paid,
                        currency,
                        plan: plan.name().to_string(),
                        occurred_at: report.paid_at,
                        attribution,
                    });
            }
        }
        true
    }

    /// Reports a Stripe subscription ending (`BillingMarketingEvents.reportSubscriptionEnded`).
    ///
    /// Emits `server/subscription_ended` to PostHog and enqueues
    /// `MarketingEventType::SubscriptionEnded` onto `QueueName::MarketingEvent`.
    pub async fn report_billing_subscription_ended(
        &self,
        pool: &PgPool,
        plans: &SubscriptionPlans,
        report: &BillingSubscriptionEndedReport,
    ) -> bool {
        if report.subscription_id.trim().is_empty()
            || report.customer_id.trim().is_empty()
            || !matches!(
                report.status.as_str(),
                "canceled" | "unpaid" | "incomplete_expired"
            )
            || report.was_replaced
        {
            return false;
        }
        let Some(plan) = report
            .plan_price_ids
            .iter()
            .find_map(|price_id| paid_plan_for_id(plans, Some(price_id.as_str())))
        else {
            return false;
        };

        let Some(owner) = find_subscription_owner(pool, &report.subscription_id).await else {
            return false;
        };

        let (lifetime_minor, paid_currency) = sum_paid_invoices(&report.customer_paid_invoices);
        let currency = paid_currency
            .or_else(|| {
                report
                    .currency
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_ascii_lowercase())
            })
            .unwrap_or_else(|| "usd".to_string());
        let ever_paid = lifetime_minor > 0;
        let reason = subscription_end_reason(
            &report.status,
            report.cancellation_reason.as_deref(),
            report.ended_at,
            ever_paid,
            report.trial_ends_at,
            owner.is_project_deleted,
        );

        let attribution = owner.attribution.unwrap_or_default();
        let mut props = attribution.utm_analytics_properties();
        props.insert("project_id".to_string(), Value::String(owner.project_id));
        props.insert(
            "subscription_id".to_string(),
            Value::String(report.subscription_id.clone()),
        );
        props.insert("plan".to_string(), Value::String(plan.name().to_string()));
        props.insert("status".to_string(), Value::String(report.status.clone()));
        props.insert("reason".to_string(), Value::String(reason.to_string()));
        props.insert("ever_paid".to_string(), Value::Bool(ever_paid));
        props.insert(
            "lifetime_amount_paid".to_string(),
            json!(amount_in_major_units(lifetime_minor, &currency)),
        );
        props.insert(
            "currency".to_string(),
            Value::String(currency.to_ascii_uppercase()),
        );
        props.insert(
            "has_custom_pricing".to_string(),
            Value::Bool(plan.is_custom_pricing()),
        );
        if let Some(ends_at) = report.trial_ends_at {
            props.insert(
                "trial_ends_at".to_string(),
                Value::String(ends_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );

        let event_id = format!(
            "{}:{}",
            MarketingEventType::SubscriptionEnded.as_str(),
            report.subscription_id
        );
        self.product_analytics.capture(ProductAnalyticsEvent {
            event: format!("server/{}", MarketingEventType::SubscriptionEnded.as_str()),
            distinct_id: owner.email.clone(),
            properties: props.clone(),
            deduplication_key: Some(event_id.clone()),
            timestamp: Some(report.ended_at),
        });

        let event = build_marketing_event(
            MarketingEventType::SubscriptionEnded,
            &event_id,
            report.ended_at,
            Some(&owner.email),
            owner.has_project_attribution.then_some(&attribution),
            props,
        );
        self.marketing.enqueue(pool, &event_id, event).await;
        true
    }
}

/// How close to a trial's end Stripe's converting invoice is raised (`TRIAL_END_INVOICE_WINDOW_IN_SECONDS`).
pub const TRIAL_END_INVOICE_WINDOW_SECS: i64 = 2 * 24 * 60 * 60;

pub(super) const ZERO_DECIMAL_CURRENCIES: &[&str] = &[
    "bif", "clp", "djf", "gnf", "jpy", "kmf", "krw", "mga", "pyg", "rwf", "ugx", "vnd", "vuv",
    "xaf", "xof", "xpf",
];

pub(super) const THREE_DECIMAL_CURRENCIES: &[&str] = &["bhd", "jod", "kwd", "omr", "tnd"];

/// Summary of one paid Stripe invoice returned when checking first-payment or lifetime revenue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaidInvoiceInfo {
    /// Stripe invoice ID (`in_...`).
    pub id: String,
    /// Minor-unit `amount_paid`.
    pub amount_paid: i64,
    /// Lowercase ISO currency code.
    pub currency: String,
    /// Unix timestamp when paid (`status_transitions.paid_at || created`).
    pub paid_at: i64,
}

/// Inputs for [`SaasAnalytics::report_billing_first_payment`].
#[derive(Debug, Clone)]
pub struct BillingInvoicePaidReport {
    /// Stripe invoice ID.
    pub invoice_id: String,
    /// Stripe customer ID.
    pub customer_id: String,
    /// Minor-unit `amount_paid`.
    pub amount_paid_minor: i64,
    /// Currency code (`"usd"`).
    pub currency: String,
    /// Stripe `billing_reason` (e.g. `"subscription_cycle"`).
    pub billing_reason: Option<String>,
    /// Unix timestamp of `invoice.created`.
    pub invoice_created: i64,
    /// Timestamp when the invoice was paid (`status_transitions.paid_at || event.created`).
    pub paid_at: DateTime<Utc>,
    /// Paid invoices of this Stripe customer (used to confirm this is the first payment).
    pub customer_paid_invoices: Vec<PaidInvoiceInfo>,
}

/// Inputs for [`SaasAnalytics::report_billing_subscription_ended`].
#[derive(Debug, Clone)]
pub struct BillingSubscriptionEndedReport {
    /// Stripe subscription ID.
    pub subscription_id: String,
    /// Stripe customer ID.
    pub customer_id: String,
    /// Terminal Stripe status (`canceled`, `unpaid`, `incomplete_expired`).
    pub status: String,
    /// Optional `cancellation_details.reason`.
    pub cancellation_reason: Option<String>,
    /// Price IDs carried on `subscription.items.data[].price.id`.
    pub plan_price_ids: Vec<String>,
    /// Subscription currency, if set.
    pub currency: Option<String>,
    /// Trial end timestamp on the subscription, if any.
    pub trial_ends_at: Option<DateTime<Utc>>,
    /// Timestamp the subscription ended.
    pub ended_at: DateTime<Utc>,
    /// Whether another subscription for the customer replaced this one (`metadata.replacedSubscriptionId`).
    pub was_replaced: bool,
    /// Paid invoices of this customer for lifetime paid calculation.
    pub customer_paid_invoices: Vec<PaidInvoiceInfo>,
}

pub(super) struct SubscriptionOwner {
    pub(super) project_id: String,
    pub(super) email: String,
    pub(super) attribution: Option<AttributionRow>,
    pub(super) has_project_attribution: bool,
    pub(super) is_project_deleted: bool,
}

pub(super) async fn find_subscription_owner(
    pool: &PgPool,
    subscription_id: &str,
) -> Option<SubscriptionOwner> {
    if let Ok(Some(row)) = sqlx::query(
        r#"SELECT "_id", "createdOwnerEmail", "billingMarketplace",
                  "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
                  "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
                  "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution"
           FROM "Project"
           WHERE "paymentProviderSubscriptionId" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(subscription_id)
    .fetch_optional(pool)
    .await
    {
        let project_id = row.try_get::<Uuid, _>("_id").ok()?;
        let email = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())?;
        let has_marketplace_col = row
            .try_get::<Option<String>, _>("billingMarketplace")
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty());
        if has_marketplace_col {
            return None;
        }
        let has_marketplace_sub: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "MarketplaceSubscription"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        .unwrap_or(false);
        if has_marketplace_sub {
            return None;
        }
        return Some(SubscriptionOwner {
            project_id: project_id.to_string(),
            email,
            attribution: Some(AttributionRow::from_sql_row(&row)),
            has_project_attribution: true,
            is_project_deleted: false,
        });
    }

    let row = sqlx::query(
        r#"SELECT "projectId", "projectCreatedByUserEmail"
           FROM "DeletedProject"
           WHERE "paymentProviderSubscriptionId" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(subscription_id)
    .fetch_optional(pool)
    .await
    .ok()??;
    let project_id = row.try_get::<Option<Uuid>, _>("projectId").ok().flatten()?;
    let email = row
        .try_get::<Option<String>, _>("projectCreatedByUserEmail")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())?;
    Some(SubscriptionOwner {
        project_id: project_id.to_string(),
        email,
        attribution: None,
        has_project_attribution: false,
        is_project_deleted: true,
    })
}

pub(super) fn amount_in_major_units(amount_minor: i64, currency: &str) -> f64 {
    let lower = currency.trim().to_ascii_lowercase();
    if ZERO_DECIMAL_CURRENCIES.contains(&lower.as_str()) {
        amount_minor as f64
    } else if THREE_DECIMAL_CURRENCIES.contains(&lower.as_str()) {
        amount_minor as f64 / 1000.0
    } else {
        amount_minor as f64 / 100.0
    }
}

pub(super) fn paid_plan_for_id<'a>(
    plans: &'a SubscriptionPlans,
    price_id: Option<&str>,
) -> Option<&'a SubscriptionPlan> {
    let price_id = price_id?.trim();
    if price_id.is_empty() {
        return None;
    }
    let plan = plans.by_id(price_id)?;
    if plan.is_custom_pricing() {
        return Some(plan);
    }
    let monthly = plan_monthly_amount_usd(Some(plan), Some(price_id))?;
    (monthly > 0).then_some(plan)
}

pub(super) fn is_first_paid_invoice(
    invoice_id: &str,
    paid_at: i64,
    paid_invoices: &[PaidInvoiceInfo],
) -> bool {
    for other in paid_invoices {
        if other.id == invoice_id || other.amount_paid <= 0 {
            continue;
        }
        if other.paid_at < paid_at || (other.paid_at == paid_at && other.id.as_str() < invoice_id) {
            return false;
        }
    }
    true
}

pub(super) fn sum_paid_invoices(paid_invoices: &[PaidInvoiceInfo]) -> (i64, Option<String>) {
    let mut total: i64 = 0;
    let mut currency: Option<String> = None;
    for inv in paid_invoices {
        if inv.amount_paid <= 0 {
            continue;
        }
        let inv_currency = inv.currency.to_ascii_lowercase();
        let chosen = currency.get_or_insert_with(|| inv_currency.clone());
        if *chosen == inv_currency {
            total = total.saturating_add(inv.amount_paid);
        }
    }
    (total, currency)
}

pub(super) fn subscription_end_reason(
    status: &str,
    cancellation_reason: Option<&str>,
    ended_at: DateTime<Utc>,
    ever_paid: bool,
    trial_ends_at: Option<DateTime<Utc>>,
    is_project_deleted: bool,
) -> &'static str {
    if is_project_deleted {
        return "project_deleted";
    }
    if !ever_paid && trial_ends_at.is_some_and(|ends| ends <= ended_at) {
        return "trial_ended_unpaid";
    }
    if status != "canceled" {
        return "payment_failed";
    }
    if matches!(
        cancellation_reason,
        Some("payment_failed" | "payment_disputed")
    ) {
        return "payment_failed";
    }
    "canceled"
}

pub(super) async fn note_test_page_acknowledged_in_welcome_checklist(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) {
    let uid = user_id.to_string().to_ascii_lowercase();
    let Ok(mut tx) = pool.begin().await else {
        return;
    };
    let existing: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "welcomeChecklistState" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE"#,
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .ok();
    let Some(raw_state) = existing else {
        let _ = tx.rollback().await;
        return;
    };
    let mut state = parse_welcome_checklist_state(raw_state.as_ref());
    if state.has_acknowledged_test_page(&uid) {
        let _ = tx.rollback().await;
        return;
    }
    state.test_page_acknowledged_by_user_ids.push(uid);
    let next_json = to_welcome_checklist_state_json(&state);
    if sqlx::query(
        r#"UPDATE "Project"
           SET "welcomeChecklistState" = $2, "updatedAt" = now()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&next_json)
    .execute(&mut *tx)
    .await
    .is_ok()
    {
        let _ = tx.commit().await;
    }
}

pub(super) fn plan_monthly_amount_usd(
    plan: Option<&SubscriptionPlan>,
    plan_id: Option<&str>,
) -> Option<i64> {
    let (Some(plan), Some(plan_id)) = (plan, plan_id) else {
        return None;
    };
    if plan.is_custom_pricing() {
        return None;
    }
    if plan.yearly_plan_id() == Some(plan_id) {
        plan.yearly_subscription_amount_in_usd()
    } else {
        plan.monthly_subscription_amount_in_usd()
    }
}

// ============================================================================
// 5. Model Hooks for Server-Side Product Analytics (`#15568`)
// ============================================================================

/// Registers additional `on_create_success` hooks for server-side product analytics
/// and activation milestones across `User`, `Monitor`, `Incident`, `StatusPage`,
/// `OnCallDutyPolicy`, `TeamMember`, and `ProjectMilestone`.
pub fn register_product_analytics_hooks(
    registry: &mut PgHookRegistry,
    pool: Option<PgPool>,
    analytics: Arc<SaasAnalytics>,
) -> Result<(), HookRegistryError> {
    for table in [
        "User",
        "Monitor",
        "Incident",
        "StatusPage",
        "OnCallDutyPolicy",
        "TeamMember",
        "ProjectMilestone",
    ] {
        registry.register_additional(
            table,
            Arc::new(ProductAnalyticsModelHooks {
                table,
                pool: pool.clone(),
                analytics: Arc::clone(&analytics),
            }),
        )?;
    }
    Ok(())
}

pub(super) struct ProductAnalyticsModelHooks {
    pub(super) table: &'static str,
    pub(super) pool: Option<PgPool>,
    pub(super) analytics: Arc<SaasAnalytics>,
}

impl fmt::Debug for ProductAnalyticsModelHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductAnalyticsModelHooks")
            .field("table", &self.table)
            .finish()
    }
}

pub(super) fn row_id_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .filter(|s| !s.is_empty())
}

pub(super) fn row_text(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

#[async_trait]
impl ModelHooks for ProductAnalyticsModelHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let props_user_id = on_create
            .create_by
            .props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let created_by_user_id =
            row_id_str(&created, "createdByUserId").and_then(|s| Uuid::parse_str(&s).ok());
        let actor_user_id = props_user_id.or(created_by_user_id);

        match self.table {
            "User" => {
                if let Some(email) = row_text(&created, "email") {
                    let user_id = row_id_str(&created, "_id").unwrap_or_default();
                    let has_password = created
                        .get("password")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    let created_at = row_text(&created, "createdAt")
                        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(Utc::now);
                    let attribution = AttributionRow::from_pg_row(&created);
                    self.analytics.on_user_created(
                        self.pool.as_ref(),
                        &user_id,
                        &email,
                        has_password,
                        created_at,
                        &attribution,
                    );
                }
            }
            "Monitor" => {
                let project_id = row_id_str(&created, "projectId").unwrap_or_default();
                if let (Some(pool), Some(uid)) = (self.pool.clone(), actor_user_id) {
                    let mut props = Map::new();
                    props.insert("project_id".to_string(), Value::String(project_id.clone()));
                    props.insert(
                        "monitor_type".to_string(),
                        Value::String(row_text(&created, "monitorType").unwrap_or_default()),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        uid,
                        "server/monitor_created",
                        props,
                    );
                }
                if let (Some(pool), Ok(pid)) = (self.pool.clone(), Uuid::parse_str(&project_id)) {
                    let analytics = Arc::clone(&self.analytics);
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        ou_runtime::requests::spawn_on(&handle, async move {
                            analytics
                                .reach_milestone(&pool, pid, "first_monitor_created", Utc::now())
                                .await;
                        });
                    }
                }
            }
            "Incident" => {
                if let (Some(pool), Some(uid)) = (self.pool.clone(), actor_user_id) {
                    let mut props = Map::new();
                    props.insert(
                        "project_id".to_string(),
                        Value::String(row_id_str(&created, "projectId").unwrap_or_default()),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        uid,
                        "server/incident_created",
                        props,
                    );
                }
            }
            "StatusPage" => {
                if let (Some(pool), Some(uid)) = (self.pool.clone(), actor_user_id) {
                    let mut props = Map::new();
                    props.insert(
                        "project_id".to_string(),
                        Value::String(row_id_str(&created, "projectId").unwrap_or_default()),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        uid,
                        "server/status_page_created",
                        props,
                    );
                }
            }
            "OnCallDutyPolicy" => {
                if let (Some(pool), Some(uid)) = (self.pool.clone(), actor_user_id) {
                    let mut props = Map::new();
                    props.insert(
                        "project_id".to_string(),
                        Value::String(row_id_str(&created, "projectId").unwrap_or_default()),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        uid,
                        "server/on_call_policy_created",
                        props,
                    );
                }
            }
            "TeamMember" => {
                // Attributed to the inviter (`onCreate.createBy.props.userId`), matching Node.
                if let (Some(pool), Some(inviter_id)) = (self.pool.clone(), props_user_id) {
                    let project_id = on_create
                        .create_by
                        .data
                        .get("projectId")
                        .and_then(ou_db_pg::relation_id::read)
                        .or_else(|| row_id_str(&created, "projectId"))
                        .unwrap_or_default();
                    let has_accepted = created
                        .get("hasAcceptedInvitation")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let mut props = Map::new();
                    props.insert("project_id".to_string(), Value::String(project_id));
                    props.insert(
                        "has_accepted_invitation".to_string(),
                        Value::Bool(has_accepted),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        inviter_id,
                        "server/team_member_invited",
                        props,
                    );
                }
            }
            "ProjectMilestone" => {
                if let (Some(pool), Some(pid), Some(milestone)) = (
                    self.pool.clone(),
                    row_id_str(&created, "projectId").and_then(|s| Uuid::parse_str(&s).ok()),
                    row_text(&created, "milestone"),
                ) {
                    let reached_at = row_text(&created, "reachedAt")
                        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(Utc::now);
                    let analytics = Arc::clone(&self.analytics);
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        ou_runtime::requests::spawn_on(&handle, async move {
                            analytics
                                .capture_milestone_event(&pool, pid, &milestone, reached_at)
                                .await;
                        });
                    }
                }
            }
            _ => {}
        }

        Ok(created)
    }
}

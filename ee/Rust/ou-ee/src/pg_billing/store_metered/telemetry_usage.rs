//! Metered telemetry usage staging, claim/report sweeps, and cost calculation.

use super::*;

struct MeteredReportPassContext<'a> {
    billing_service: &'a BillingService,
    provider: &'a dyn BillingProvider,
    payg: &'a PgPayAsYouGoService,
    cache: Option<&'a dyn CacheBackend>,
    mailer: Option<&'a dyn BillingMailer>,
    dashboard_url: &'a str,
    now: DateTime<Utc>,
    start_pass_when_done: bool,
    tuning: MeteredReportTuning,
}

struct ProjectTelemetryReportContext<'a> {
    project_id: Uuid,
    metered_sub_id: &'a str,
    billing_service: &'a BillingService,
    provider: &'a dyn BillingProvider,
    payment_check: &'a PgMeteredPaymentCheck<'a>,
    pacer: &'a PaymentProviderWritePacer,
    now: DateTime<Utc>,
}

impl PgBillingStore {
    /// Marks unreported `"TelemetryUsageBilling"` rows as reported and returns count processed
    /// (used when no Stripe provider is configured).
    /// Never marks `"TelemetryUsageBilling"` rows reported without a configured billing provider
    /// (`#14484` Finding 1); use [`Self::report_telemetry_metered_plan_with_alerts`] with a live
    /// provider so usage is reported to Stripe before being marked reported.
    pub async fn report_telemetry_metered_plan(
        &self,
        _now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        Ok(0)
    }

    /// Node's `MeteredPlan:ReportTelemetryMeteredPlan`: Valkey pass cursor
    /// (`billing-metered-report-pass-v1`), distributed lock, claim -> Stripe
    /// `add_or_update_metered_pricing` (idempotency key = `billingReportId`) -> release on
    /// non-unknown failure (keep claim on `UsageWriteOutcomeUnknown`), waives unauthorized/
    /// pre-cutoff usage, reports active monitors, and fires telemetry spend alerts.
    pub async fn report_telemetry_metered_plan_with_provider(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
    ) -> Result<u64, String> {
        self.report_telemetry_metered_plan_with_alerts(
            billing_service,
            payg,
            cache,
            semaphore,
            None,
            "",
            now,
            start_pass_when_done,
        )
        .await
    }

    /// Full daily metered report pass with optional [`BillingMailer`] for spend alerts
    /// (`#14484` Findings 1, 3, 4), using [`MeteredReportTuning::default`].
    #[allow(clippy::too_many_arguments)]
    pub async fn report_telemetry_metered_plan_with_alerts(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
    ) -> Result<u64, String> {
        self.report_telemetry_metered_plan_with_tuning(
            billing_service,
            payg,
            cache,
            semaphore,
            mailer,
            dashboard_url,
            now,
            start_pass_when_done,
            MeteredReportTuning::default(),
        )
        .await
    }

    /// Full daily metered report pass honoring operator concurrency and Stripe write-pacing
    /// settings (`BILLING_METERED_REPORT_CONCURRENCY`, `BILLING_STRIPE_MIN_INTERVAL_MS`, `#14693`).
    #[allow(clippy::too_many_arguments)]
    pub async fn report_telemetry_metered_plan_with_tuning(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
        tuning: MeteredReportTuning,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            // Never mark usage rows reported when no payment provider is configured (#14484 #1).
            return Ok(0);
        };
        let held = semaphore
            .lock(LockRequest {
                namespace: METERED_REPORT_LOCK_NAMESPACE.to_string(),
                key: METERED_REPORT_LOCK_KEY.to_string(),
                lock_timeout: Some(Duration::from_secs(300)),
                acquire_timeout: Some(Duration::from_secs(5)),
                ..LockRequest::default()
            })
            .await
            .ok();

        let res = self
            .run_metered_report_pass(MeteredReportPassContext {
                billing_service,
                provider: provider.as_ref(),
                payg,
                cache,
                mailer,
                dashboard_url,
                now,
                start_pass_when_done,
                tuning,
            })
            .await;

        release_optional_lock(semaphore, held).await;
        res
    }

    async fn run_metered_report_pass(
        &self,
        ctx: MeteredReportPassContext<'_>,
    ) -> Result<u64, String> {
        let MeteredReportPassContext {
            billing_service,
            provider,
            payg,
            cache,
            mailer,
            dashboard_url,
            now,
            start_pass_when_done,
            tuning,
        } = ctx;
        let existing: Option<MeteredReportPassState> = match cache {
            Some(c) => c
                .get(METERED_REPORT_PASS_KEY)
                .await
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            None => None,
        };
        let (mut state, started_new_pass) = match existing {
            Some(prev) if prev.completed_at.is_some() => {
                if !start_pass_when_done && prev.started_at.date_naive() == now.date_naive() {
                    set_billing_metered_report_pass_projects_left(0);
                    return Ok(0);
                }
                (
                    MeteredReportPassState {
                        started_at: now,
                        after_project_id: None,
                        completed_at: None,
                        projects_reported: 0,
                    },
                    true,
                )
            }
            Some(prev) => (prev, false),
            None => (
                MeteredReportPassState {
                    started_at: now,
                    after_project_id: None,
                    completed_at: None,
                    projects_reported: 0,
                },
                true,
            ),
        };
        if started_new_pass {
            count_billing_metered_report_pass_started();
        }

        let mut rows_reported = 0u64;
        let payment_check = PgMeteredPaymentCheck::new(payg, provider, now);
        let concurrency = tuning.concurrency.max(1);
        let pacer = PaymentProviderWritePacer::new(tuning.stripe_min_interval);

        loop {
            let after = state.after_project_id.unwrap_or_else(Uuid::nil);
            let page: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
                r#"SELECT _id, "paymentProviderMeteredSubscriptionId", "billingMarketplace"
                   FROM "Project"
                   WHERE "deletedAt" IS NULL AND _id > $1
                   ORDER BY _id ASC
                   LIMIT 500"#,
            )
            .bind(after)
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;

            if page.is_empty() {
                state.completed_at = Some(now);
                self.save_metered_pass(cache, &state).await;
                let duration_secs =
                    (now - state.started_at).num_milliseconds().max(0) as f64 / 1000.0;
                record_billing_metered_report_pass_finished(duration_secs);
                set_billing_metered_report_pass_projects_left(0);
                break;
            }

            for chunk in page.chunks(concurrency) {
                let results = join_all(chunk.iter().map(|(pid, metered_sub_id, marketplace)| {
                    let payment_check = &payment_check;
                    let pacer = &pacer;
                    async move {
                        let mut project_rows = 0u64;
                        if marketplace.is_none() {
                            if let Some(sub_id) =
                                metered_sub_id.as_deref().filter(|s| !s.is_empty())
                            {
                                match self
                                    .report_project_telemetry_usage(
                                        &ProjectTelemetryReportContext {
                                            project_id: *pid,
                                            metered_sub_id: sub_id,
                                            billing_service,
                                            provider,
                                            payment_check,
                                            pacer,
                                            now,
                                        },
                                        payg,
                                    )
                                    .await
                                {
                                    Ok(count) => project_rows += count,
                                    Err(err) => {
                                        log_billing_error(&format!(
                                            "ReportTelemetryMeteredPlan project={pid}: project telemetry report failed ({err}); continuing"
                                        ));
                                    }
                                }
                                if let Err(err) = self
                                    .report_active_monitor_usage_with_provider_paced(
                                        Some(*pid),
                                        billing_service,
                                        payg,
                                        Some(pacer),
                                        now,
                                    )
                                    .await
                                {
                                    log_billing_error(&format!(
                                        "ReportTelemetryMeteredPlan project={pid}: active monitor report failed ({err}); continuing"
                                    ));
                                }
                                if let Some(m) = mailer {
                                    let _ = self
                                        .send_telemetry_spend_alerts_for_project(
                                            *pid,
                                            m,
                                            cache,
                                            dashboard_url,
                                            now,
                                        )
                                        .await;
                                }
                            }
                        }
                        (*pid, project_rows)
                    }
                }))
                .await;

                for (pid, project_rows) in results {
                    rows_reported += project_rows;
                    state.after_project_id = Some(pid);
                    state.projects_reported += 1;
                }
            }
            self.save_metered_pass(cache, &state).await;
            let remaining: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "Project" WHERE "deletedAt" IS NULL AND _id > $1"#,
            )
            .bind(state.after_project_id.unwrap_or_else(Uuid::nil))
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0);
            set_billing_metered_report_pass_projects_left(u64::try_from(remaining).unwrap_or(0));
        }
        Ok(rows_reported)
    }

    /// Waives unreported `"TelemetryUsageBilling"` rows by setting `totalCostInUSD = 0`
    /// (`TelemetryUsageBillingService.waiveUnreportedUsageBilling`, `#14484` #1).
    pub async fn waive_unreported_telemetry_usage(
        &self,
        project_id: Uuid,
        product_type: Option<ProductType>,
        before: Option<DateTime<Utc>>,
    ) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "TelemetryUsageBilling"
               SET "totalCostInUSD" = 0, "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
                 AND ($2::text IS NULL OR "productType" = $2)
                 AND ($3::timestamptz IS NULL OR "createdAt" < $3)"#,
        )
        .bind(project_id)
        .bind(product_type.map(ProductType::as_str))
        .bind(before)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Stages one daily `"TelemetryUsageBilling"` row with NOT NULL `primaryEntityId` and
    /// Node's canonical retention-prorated cost formula (`$0.10/GB * max(retention_days, 7) / 15.0`,
    /// `0.0` when `is_billable` is `false`, `#14484` Findings 1 & 2).
    #[allow(clippy::too_many_arguments)]
    pub async fn stage_telemetry_usage_row(
        &self,
        project_id: Uuid,
        primary_entity_id: Uuid,
        primary_entity_type: Option<&str>,
        day_utc: &str,
        product_type: ProductType,
        retention_days: i32,
        data_ingested_in_gb: f64,
        is_billable: bool,
    ) -> Result<Uuid, sqlx::Error> {
        let effective_retention = retention_days.max(7);
        let cost_usd = calculate_telemetry_usage_cost_usd(
            data_ingested_in_gb,
            effective_retention,
            is_billable,
        );
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryUsageBilling" (
                   _id, version, "projectId", "primaryEntityId", "primaryEntityType",
                   day, "productType", "retainTelemetryDataForDays",
                   "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, false)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(primary_entity_id)
        .bind(primary_entity_type)
        .bind(day_utc)
        .bind(product_type.as_str())
        .bind(effective_retention)
        .bind(data_ingested_in_gb)
        .bind(cost_usd)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn report_project_telemetry_usage(
        &self,
        ctx: &ProjectTelemetryReportContext<'_>,
        payg: &PgPayAsYouGoService,
    ) -> Result<u64, String> {
        let ProjectTelemetryReportContext {
            project_id,
            provider,
            now,
            ..
        } = *ctx;
        let Some(auth) = payg
            .authorize_usage_now(project_id, true, Some(provider), now)
            .await?
        else {
            self.waive_unreported_telemetry_usage(project_id, None, None)
                .await
                .map_err(billing_err_str)?;
            return Ok(0);
        };

        // Old usage is no debt of a customer who adds their first card: what was counted
        // before the project's telemetry starts to be billed is waived, and never staged.
        // Nothing is charged while it could not be waived.
        let billing_start = payg
            .telemetry_billing_start(project_id, provider, now)
            .await;
        let starts_at = billing_start.as_ref().ok().copied().flatten();
        if let Some(starts_at) = starts_at {
            self.waive_unreported_telemetry_usage(project_id, None, Some(starts_at))
                .await
                .map_err(billing_err_str)?;
        }
        let staged = self.stage_telemetry_usage(project_id, starts_at, now).await;
        // The start could not be read: the days are staged, so the usage pages show them,
        // and nothing is charged until a later report reads it and waives what is before it.
        billing_start?;

        let reported = self.report_unreported_telemetry_usage(ctx, &auth).await;
        // A day that failed to stage kept none of the others from being billed.
        match staged {
            Ok(()) => reported,
            Err(err) => reported.and(Err(err)),
        }
    }

    /// Stages the usage of every day of the past week `project_id` sent telemetry on and has
    /// no usage row of yet, from `starts_at` on, each product at its price
    /// (`stageUnstagedTelemetryUsageForProject`). A day that fails is staged by the next
    /// report; the first failure is answered once every product was tried.
    async fn stage_telemetry_usage(
        &self,
        project_id: Uuid,
        starts_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let Some(clickhouse) = self.clickhouse.as_ref() else {
            return Ok(());
        };
        let staging = UsageStaging {
            pool: &self.pool,
            clickhouse,
        };
        let mut first_failure = None;
        for product in UsageProduct::ALL {
            let staged = staging
                .stage_unstaged_days(project_id, product, starts_at, UsageCost::Billed, now)
                .await;
            if let Err(err) = staged {
                first_failure.get_or_insert_with(|| err.to_string());
            }
        }
        first_failure.map_or(Ok(()), Err)
    }

    /// Charges a project's unreported usage, a product at a time, once it comes to a dollar.
    async fn report_unreported_telemetry_usage(
        &self,
        ctx: &ProjectTelemetryReportContext<'_>,
        auth: &LiveUsageAuthorization,
    ) -> Result<u64, String> {
        let ProjectTelemetryReportContext {
            project_id,
            metered_sub_id,
            billing_service,
            provider,
            payment_check,
            pacer,
            now,
        } = *ctx;
        let rows: Vec<(Uuid, String, f64)> = sqlx::query_as(
            r#"SELECT _id, "productType", COALESCE("totalCostInUSD"::float8, 0.0)
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(billing_err_str)?;

        if rows.is_empty() {
            return Ok(0);
        }

        let mut by_product: HashMap<ProductType, (Vec<Uuid>, f64)> = HashMap::new();
        for (id, raw_product, cost) in rows {
            if let Some(product) = ProductType::parse(&raw_product) {
                let entry = by_product
                    .entry(product)
                    .or_insert_with(|| (Vec::new(), 0.0));
                entry.0.push(id);
                entry.1 += cost;
            }
        }

        let mut total_rows_reported = 0u64;
        for (product, (ids, total_usd)) in by_product {
            if total_usd < 1.0 || !billing_service.has_metered_plan_price_id(product) {
                continue;
            }
            let total_cents = (total_usd * 100.0).round() as u64;
            let report_id = Uuid::new_v4();
            let claimed: Vec<Uuid> = sqlx::query_scalar(
                r#"UPDATE "TelemetryUsageBilling"
                   SET "isReportedToBillingProvider" = true,
                       "reportedToBillingProviderAt" = $2,
                       "billingReportId" = $3,
                       "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND _id = ANY($4::uuid[])
                     AND "isReportedToBillingProvider" = false
                     AND "deletedAt" IS NULL
                   RETURNING _id"#,
            )
            .bind(project_id)
            .bind(now)
            .bind(report_id)
            .bind(&ids)
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;
            if claimed.is_empty() {
                continue;
            }

            let report_id_str = report_id.to_string();
            let mut opts = MeteredUsageWriteOptions::new(payment_check);
            opts.live_authorization = Some(auth);
            opts.idempotency_key = Some(&report_id_str);
            let plan = billing_service.metered_plan(product);
            pacer.before_write().await;
            let write_result = provider
                .add_or_update_metered_pricing(metered_sub_id, &plan, total_cents, opts)
                .await;
            count_billing_metered_report(product.as_str(), write_result.is_ok());
            match write_result {
                Ok(()) => {
                    total_rows_reported += claimed.len() as u64;
                }
                Err(BillingError::UsageWriteOutcomeUnknown(msg)) => {
                    tracing::error!("Telemetry usage outcome unknown for {project_id}/{report_id}; keeping claimed: {msg}");
                    return Err(msg);
                }
                Err(err) => {
                    let release_res = sqlx::query(
                        r#"UPDATE "TelemetryUsageBilling"
                           SET "isReportedToBillingProvider" = false,
                               "reportedToBillingProviderAt" = NULL,
                               "billingReportId" = NULL,
                               "updatedAt" = NOW()
                           WHERE "projectId" = $1
                             AND _id = ANY($2::uuid[])
                             AND "billingReportId" = $3"#,
                    )
                    .bind(project_id)
                    .bind(&claimed)
                    .bind(report_id)
                    .execute(&self.pool)
                    .await;
                    return Err(format_claim_release_outcome(
                        &err.to_string(),
                        release_res.err(),
                        project_id,
                        report_id,
                    ));
                }
            }
        }
        Ok(total_rows_reported)
    }

    async fn save_metered_pass(
        &self,
        cache: Option<&dyn CacheBackend>,
        state: &MeteredReportPassState,
    ) {
        if let (Some(cache), Ok(encoded)) = (cache, serde_json::to_string(state)) {
            let _ = cache
                .set(
                    METERED_REPORT_PASS_KEY,
                    encoded,
                    Duration::from_secs(PASS_CURSOR_TTL_SECS),
                )
                .await;
        }
    }
}

/// Node's telemetry usage cost formula (`$0.10/GB` for 15-day retention, 7-day minimum,
/// `$0.0` when `is_billable` is `false`, `#14484` Findings 1 & 2).
pub fn calculate_telemetry_usage_cost_usd(
    data_ingested_in_gb: f64,
    retention_days: i32,
    is_billable: bool,
) -> f64 {
    if !is_billable || !data_ingested_in_gb.is_finite() || data_ingested_in_gb <= 0.0 {
        return 0.0;
    }
    let effective_days = f64::from(retention_days.max(7));
    data_ingested_in_gb * 0.10 * (effective_days / 15.0)
}

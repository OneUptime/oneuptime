//! Telemetry monthly milestone and daily 3x spike spend alerts.

use super::*;

/// Monthly spend alert milestones in USD (`ee/Server/Billing/TelemetrySpendAlertService.ts`).
pub const TELEMETRY_SPEND_ALERT_MILESTONES_USD: &[f64] =
    &[50.0, 200.0, 500.0, 1000.0, 2500.0, 5000.0];

/// Minimum daily spend in USD before a daily 3x spike alert fires.
pub const TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD: f64 = 25.0;

/// Minimum trailing 7-day baseline daily spend in USD for a spike alert.
pub const TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD: f64 = 1.0;

/// Minimum prior days with positive spend in the trailing 7-day baseline window.
pub const TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS: usize = 3;

/// Spike ratio threshold (`latest_day >= 3x baseline`).
pub const TELEMETRY_SPEND_SPIKE_MULTIPLIER: f64 = 3.0;

/// One daily telemetry billing row input to [`evaluate_telemetry_spend_alert`].
#[derive(Debug, Clone)]
pub struct TelemetrySpendRow {
    /// UTC date string `YYYY-MM-DD`.
    pub utc_day: String,
    /// Product type (`Logs`, `Traces`, `Metrics`, etc.).
    pub product_type: String,
    /// Total cost in USD.
    pub total_cost_in_usd: f64,
}

/// Evaluated spend-alert triggers for a project (`#14484` Finding 1).
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetrySpendEvaluation {
    /// Current UTC month key `YYYY-MM`.
    pub month_key: String,
    /// Total month-to-date cost in USD.
    pub month_to_date_usd: f64,
    /// Highest crossed milestone in USD this month, if any.
    pub milestone_usd: Option<f64>,
    /// Daily spike trigger `(latest_day, latest_day_usd, baseline_daily_usd)`, if any.
    pub spike: Option<(String, f64, f64)>,
    /// Product with the highest month-to-date cost, if any.
    pub top_signal: Option<String>,
}

/// Evaluates monthly milestone and 3x daily spike spend alerts from `rows`
/// (Node's `evaluateTelemetrySpendAlert`, `#14484` Finding 1).
pub fn evaluate_telemetry_spend_alert(
    rows: &[TelemetrySpendRow],
    now: DateTime<Utc>,
) -> TelemetrySpendEvaluation {
    let month_key = now.format("%Y-%m").to_string();
    let month_prefix = format!("{month_key}-");
    let mut cost_by_day: BTreeMap<String, f64> = BTreeMap::new();
    let mut signal_totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut month_to_date_usd = 0.0f64;

    for row in rows {
        if !row.total_cost_in_usd.is_finite() || row.total_cost_in_usd <= 0.0 {
            continue;
        }
        *cost_by_day.entry(row.utc_day.clone()).or_insert(0.0) += row.total_cost_in_usd;
        if row.utc_day.starts_with(&month_prefix) {
            month_to_date_usd += row.total_cost_in_usd;
            *signal_totals.entry(row.product_type.clone()).or_insert(0.0) += row.total_cost_in_usd;
        }
    }

    let milestone_usd = TELEMETRY_SPEND_ALERT_MILESTONES_USD
        .iter()
        .copied()
        .rfind(|&m| month_to_date_usd >= m);

    let top_signal = signal_totals
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k);

    let latest_month_day = cost_by_day
        .keys()
        .rfind(|d| d.starts_with(&month_prefix))
        .cloned();

    let spike = latest_month_day.and_then(|latest_day| {
        let latest_cost = cost_by_day.get(&latest_day).copied().unwrap_or(0.0);
        let latest_date = chrono::NaiveDate::parse_from_str(&latest_day, "%Y-%m-%d").ok()?;
        let window_start = (latest_date - ChronoDuration::days(7))
            .format("%Y-%m-%d")
            .to_string();
        let prior: Vec<f64> = cost_by_day
            .iter()
            .filter(|(d, c)| {
                d.as_str() >= window_start.as_str() && d.as_str() < latest_day.as_str() && **c > 0.0
            })
            .map(|(_, c)| *c)
            .collect();
        if prior.len() < TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS {
            return None;
        }
        let baseline = prior.iter().sum::<f64>() / prior.len() as f64;
        (latest_cost >= TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD
            && baseline >= TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD
            && latest_cost >= baseline * TELEMETRY_SPEND_SPIKE_MULTIPLIER)
            .then_some((latest_day, latest_cost, baseline))
    });

    TelemetrySpendEvaluation {
        month_key,
        month_to_date_usd,
        milestone_usd,
        spike,
        top_signal,
    }
}

impl PgBillingStore {
    /// Evaluates and emails telemetry spend alerts (`TelemetrySpendAlert.hbs`) to project
    /// owners and `Project.financeAccountingEmail`, deduplicated via `cache` (`#14484` #1).
    pub async fn send_telemetry_spend_alerts_for_project(
        &self,
        project_id: Uuid,
        mailer: &dyn BillingMailer,
        cache: Option<&dyn CacheBackend>,
        dashboard_url: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let project_meta: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT name, "financeAccountingEmail" FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((project_name, finance_email)) = project_meta else {
            return Ok(0);
        };

        let lookback_start = (now - ChronoDuration::days(40))
            .format("%Y-%m-%d")
            .to_string();
        let db_rows: Vec<(String, String, f64)> = sqlx::query_as(
            r#"SELECT day, "productType", COALESCE("totalCostInUSD"::float8, 0.0)
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1 AND day >= $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&lookback_start)
        .fetch_all(&self.pool)
        .await?;
        let spend_rows: Vec<TelemetrySpendRow> = db_rows
            .into_iter()
            .map(
                |(utc_day, product_type, total_cost_in_usd)| TelemetrySpendRow {
                    utc_day,
                    product_type,
                    total_cost_in_usd,
                },
            )
            .collect();
        let eval = evaluate_telemetry_spend_alert(&spend_rows, now);
        if eval.milestone_usd.is_none() && eval.spike.is_none() {
            return Ok(0);
        }

        let mut recipients: Vec<String> = self
            .find_project_owners(project_id)
            .await?
            .into_iter()
            .map(|(_, email)| email.to_ascii_lowercase())
            .collect();
        if let Some(fin) = finance_email.as_deref() {
            for addr in parse_email_list(fin) {
                let lower = addr.to_ascii_lowercase();
                if !recipients.contains(&lower) {
                    recipients.push(lower);
                }
            }
        }
        let base = dashboard_url.trim_end_matches('/');
        let usage_link = format!("{base}/dashboard/{project_id}/settings/usage-history");
        let billing_link = format!("{base}/dashboard/{project_id}/settings/billing");
        let mut sent = 0u64;

        let mut alerts: Vec<(String, Duration, String, String)> = Vec::new();
        if let Some(threshold) = eval.milestone_usd {
            let dedup = format!(
                "Billing.TelemetrySpendAlert:milestone:{project_id}:{}:{threshold:.0}",
                eval.month_key
            );
            let subject =
                format!("[{project_name}] Telemetry spend reached ${threshold:.0} this month");
            let summary = format!(
                "{project_name} reached ${:.2} in month-to-date telemetry spend (milestone: ${threshold:.0}).",
                eval.month_to_date_usd
            );
            alerts.push((dedup, Duration::from_secs(45 * 86_400), subject, summary));
        }
        if let Some((day, latest_usd, baseline_usd)) = eval.spike {
            let dedup = format!("Billing.TelemetrySpendAlert:spike:{project_id}:{day}");
            let subject = format!("[{project_name}] Unusual telemetry spend spike on {day}");
            let summary = format!(
                "{project_name} spent ${latest_usd:.2} on {day}, more than 3x its trailing daily average (${baseline_usd:.2})."
            );
            alerts.push((dedup, Duration::from_secs(14 * 86_400), subject, summary));
        }

        for (dedup_key, ttl, subject, summary) in alerts {
            if let Some(c) = cache {
                if c.get(&dedup_key).await.ok().flatten().is_some() {
                    continue;
                }
                let _ = c.set(&dedup_key, "1".to_string(), ttl).await;
            }
            for email in &recipients {
                let mut vars = Map::new();
                vars.insert(
                    "projectName".to_string(),
                    Value::String(project_name.clone()),
                );
                vars.insert("title".to_string(), Value::String(subject.clone()));
                vars.insert("summary".to_string(), Value::String(summary.clone()));
                vars.insert(
                    "monthToDateSpend".to_string(),
                    Value::String(format!("${:.2}", eval.month_to_date_usd)),
                );
                vars.insert(
                    "topSignal".to_string(),
                    Value::String(eval.top_signal.clone().unwrap_or_default()),
                );
                vars.insert("usageLink".to_string(), Value::String(usage_link.clone()));
                vars.insert(
                    "billingLink".to_string(),
                    Value::String(billing_link.clone()),
                );
                let _ = mailer
                    .send_template(
                        email,
                        &subject,
                        "TelemetrySpendAlert.hbs",
                        vars,
                        Some(project_id),
                    )
                    .await;
                sent += 1;
            }
        }
        Ok(sent)
    }
}

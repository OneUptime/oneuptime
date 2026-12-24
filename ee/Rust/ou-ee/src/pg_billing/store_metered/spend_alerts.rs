//! The emails that tell a project's owners, and whoever pays for it, that its telemetry passed an
//! amount this month or cost far more in a day than it usually does (Node's
//! `TelemetrySpendAlertService`): one for each amount and month, and one for each such day.

use super::*;
use chrono::{Datelike, NaiveDate, SecondsFormat};
use ou_cache::{AtomicCacheBackend, CacheError};
use ou_telemetry_jobs::telemetry_usage::staging::start_of_day;

/// The amounts a month's telemetry is told of, in USD.
const MILESTONES_USD: [f64; 6] = [50.0, 200.0, 500.0, 1000.0, 2500.0, 5000.0];

/// What a day costs at least, in USD, to be told as a sudden one.
const SPIKE_MIN_DAILY_USD: f64 = 10.0;

/// What the days before it cost at least on average, in USD.
const SPIKE_MIN_BASELINE_USD: f64 = 1.0;

/// How many of the days before it cost something at least.
const SPIKE_MIN_BASELINE_DAYS: usize = 3;

/// How many times the average of the days before it a sudden day costs.
const SPIKE_MULTIPLIER: f64 = 3.0;

/// How many days before a day say what is usual.
const BASELINE_WINDOW_DAYS: i64 = 7;

/// How long an amount stays told: past the end of its month.
const MILESTONE_TOLD_FOR: Duration = Duration::from_secs(45 * 24 * 60 * 60);

/// How long a sudden day stays told.
const SPIKE_TOLD_FOR: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// What a product cost on one day.
#[derive(Debug, Clone, PartialEq)]
struct DailySpend {
    /// The day the usage is of, UTC.
    day: NaiveDate,
    product_type: String,
    usd: f64,
}

/// What the people of a project are told of.
#[derive(Debug, Clone, PartialEq)]
enum SpendAlert {
    /// The month's telemetry passed an amount.
    Milestone { month: String, usd: f64 },
    /// A day cost far more than `usual`, the average of the days before it.
    Spike {
        day: NaiveDate,
        usd: f64,
        usual: f64,
    },
}

impl SpendAlert {
    /// The key it is noted under once it was told, and for how long: Node's, so that what Node
    /// told is not told again.
    fn note(&self, project_id: Uuid) -> (String, Duration) {
        const NAMESPACE: &str = "Billing.TelemetrySpendAlert";
        match self {
            Self::Milestone { month, usd } => (
                format!("{NAMESPACE}-milestone:{project_id}:{month}:{usd}"),
                MILESTONE_TOLD_FOR,
            ),
            Self::Spike { day, .. } => (
                format!("{NAMESPACE}-spike:{project_id}:{day}"),
                SPIKE_TOLD_FOR,
            ),
        }
    }
}

/// What a project's telemetry cost this month.
#[derive(Debug, PartialEq)]
struct SpendThisMonth {
    usd: f64,
    /// The product that cost most.
    top_product: Option<String>,
    /// What there is to tell, what matters most first: the highest amount passed, then the latest
    /// day if it was a sudden one.
    alerts: Vec<SpendAlert>,
}

/// What `spend` comes to in the month of `now` (`evaluateTelemetrySpendAlert`).
fn spend_this_month(spend: &[DailySpend], now: DateTime<Utc>) -> SpendThisMonth {
    let today = now.date_naive();
    let is_this_month =
        |day: &NaiveDate| (day.year(), day.month()) == (today.year(), today.month());
    let mut by_day: BTreeMap<NaiveDate, f64> = BTreeMap::new();
    let mut by_product: BTreeMap<&str, f64> = BTreeMap::new();
    let mut usd = 0.0;
    for spent in spend {
        if !spent.usd.is_finite() || spent.usd <= 0.0 {
            continue;
        }
        *by_day.entry(spent.day).or_default() += spent.usd;
        if is_this_month(&spent.day) {
            usd += spent.usd;
            *by_product.entry(&spent.product_type).or_default() += spent.usd;
        }
    }
    let top_product = by_product.into_iter().max_by(|a, b| a.1.total_cmp(&b.1));

    let milestone = MILESTONES_USD.into_iter().rfind(|amount| usd >= *amount);
    let milestone = milestone.map(|usd| SpendAlert::Milestone {
        month: today.format("%Y-%m").to_string(),
        usd,
    });
    let latest = by_day.iter().rfind(|(day, _)| is_this_month(day));
    let spike = latest.and_then(|(day, usd)| {
        let window = *day - ChronoDuration::days(BASELINE_WINDOW_DAYS)..*day;
        let before: Vec<f64> = by_day.range(window).map(|(_, usd)| *usd).collect();
        let usual = before.iter().sum::<f64>() / before.len() as f64;
        let is_sudden = before.len() >= SPIKE_MIN_BASELINE_DAYS
            && *usd >= SPIKE_MIN_DAILY_USD
            && usual >= SPIKE_MIN_BASELINE_USD
            && *usd >= usual * SPIKE_MULTIPLIER;
        is_sudden.then_some(SpendAlert::Spike {
            day: *day,
            usd: *usd,
            usual,
        })
    });
    SpendThisMonth {
        usd,
        top_product: top_product.map(|(product, _)| product.to_string()),
        alerts: milestone.into_iter().chain(spike).collect(),
    }
}

/// Notes that `alert` is told, and says whether nobody had noted it: of the servers that report at
/// the same moment one tells it. Without Valkey there is one server, whose runs keep each other
/// out.
async fn note_alert(
    cache: &dyn CacheBackend,
    alert: &SpendAlert,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, CacheError> {
    let (key, told_for) = alert.note(project_id);
    let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    if let Some(valkey) = cache.as_valkey() {
        return valkey.set_if_absent(&key, at, told_for).await;
    }
    let is_noted = cache.get(&key).await?.is_some();
    if !is_noted {
        cache.set(&key, at, told_for).await?;
    }
    Ok(!is_noted)
}

/// The first of `alerts` nobody was told of. Every one of them is noted as told from now on, as
/// one email covers a day that passes an amount and is a sudden one. While Valkey cannot say what
/// was told, nothing is: the same email would go out each day.
async fn first_untold<'a>(
    cache: &dyn CacheBackend,
    alerts: &'a [SpendAlert],
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Option<&'a SpendAlert> {
    let mut untold = None;
    for alert in alerts {
        match note_alert(cache, alert, project_id, now).await {
            Ok(is_new) => untold = untold.or(is_new.then_some(alert)),
            Err(err) => {
                tracing::warn!(
                    "TelemetrySpendAlert: could not find out whether the people of project {project_id} were told what its telemetry costs, so they are not told now: {err}"
                );
                break;
            }
        }
    }
    untold
}

impl PgBillingStore {
    /// What a project's telemetry cost on each day of the month of `now`, and on the days its
    /// first day is compared with. A day's usage is dated at its first moment.
    async fn telemetry_spend(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<DailySpend>, sqlx::Error> {
        let today = now.date_naive();
        let first_day = today.with_day(1).unwrap_or(today);
        let from = start_of_day(first_day) - ChronoDuration::days(BASELINE_WINDOW_DAYS + 1);
        let spend: Vec<(NaiveDate, String, f64)> = sqlx::query_as(
            r#"SELECT ("createdAt" AT TIME ZONE 'UTC')::date, "productType",
                      SUM("totalCostInUSD")::float8
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1 AND "createdAt" >= $2 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
               GROUP BY 1, 2"#,
        )
        .bind(project_id)
        .bind(from)
        .fetch_all(&self.pool)
        .await?;
        let spend = spend
            .into_iter()
            .map(|(day, product_type, usd)| DailySpend {
                day,
                product_type,
                usd,
            });
        Ok(spend.collect())
    }

    /// A project's name, and who is told what it spends: its owners, then the addresses its bills
    /// go to. None of a project that is gone.
    async fn told_of_spend(
        &self,
        project_id: Uuid,
    ) -> Result<Option<(String, Vec<String>)>, sqlx::Error> {
        let project: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT name, "financeAccountingEmail" FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((name, billed_at)) = project else {
            return Ok(None);
        };
        let owners = self.find_project_owners(project_id).await?;
        let mut told: Vec<String> = Vec::new();
        for address in owners
            .into_iter()
            .map(|(_, email)| email.to_lowercase())
            .chain(parse_email_list(billed_at.as_deref().unwrap_or_default()))
        {
            if !told.contains(&address) {
                told.push(address);
            }
        }
        Ok(Some((name, told)))
    }

    /// Emails a project's people what its telemetry cost, when there is something to tell of it
    /// that nobody was told before (`evaluateAndNotify`): how many emails it sent.
    pub async fn send_telemetry_spend_alerts_for_project(
        &self,
        project_id: Uuid,
        mailer: &dyn BillingMailer,
        cache: &dyn CacheBackend,
        dashboard_url: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let spend = spend_this_month(&self.telemetry_spend(project_id, now).await?, now);
        if spend.alerts.is_empty() {
            return Ok(0);
        }
        // Nobody to tell is no reason to note it: somebody may come.
        let told = self.told_of_spend(project_id).await?;
        let Some((project_name, recipients)) = told.filter(|(_, people)| !people.is_empty()) else {
            return Ok(0);
        };
        let Some(alert) = first_untold(cache, &spend.alerts, project_id, now).await else {
            return Ok(0);
        };

        let (subject, summary) = match alert {
            SpendAlert::Milestone { usd: threshold, .. } => (
                format!("[{project_name}] Telemetry spend reached ${threshold:.0} this month"),
                format!(
                    "{project_name} reached ${:.2} in month-to-date telemetry spend (milestone: ${threshold:.0}).",
                    spend.usd
                ),
            ),
            SpendAlert::Spike { day, usd, usual } => (
                format!("[{project_name}] Unusual telemetry spend spike on {day}"),
                format!(
                    "{project_name} spent ${usd:.2} on {day}, more than 3x its trailing daily average (${usual:.2})."
                ),
            ),
        };
        let base = dashboard_url.trim_end_matches('/');
        let vars = [
            ("projectName", project_name),
            ("title", subject.clone()),
            ("summary", summary),
            ("monthToDateSpend", format!("${:.2}", spend.usd)),
            ("topSignal", spend.top_product.unwrap_or_default()),
            (
                "usageLink",
                format!("{base}/dashboard/{project_id}/settings/usage-history"),
            ),
            (
                "billingLink",
                format!("{base}/dashboard/{project_id}/settings/billing"),
            ),
        ];
        let vars = vars.map(|(name, value)| (name.to_string(), Value::String(value)));
        let vars: Map<String, Value> = vars.into_iter().collect();
        let mut sent = 0;
        for email in &recipients {
            let template = "TelemetrySpendAlert.hbs";
            let mail =
                mailer.send_template(email, &subject, template, vars.clone(), Some(project_id));
            match mail.await {
                Ok(()) => sent += 1,
                Err(err) => tracing::error!(
                    "TelemetrySpendAlert: an email to the people of project {project_id} could not be sent: {err}"
                ),
            }
        }
        Ok(sent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A day of November or December 2026.
    fn day(month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, month, day).unwrap_or_default()
    }

    /// The morning after the 22nd of December.
    fn now() -> DateTime<Utc> {
        start_of_day(day(12, 23)) + ChronoDuration::hours(8)
    }

    fn spend(product: &str, days: &[(NaiveDate, f64)]) -> Vec<DailySpend> {
        let days = days.iter().map(|(day, usd)| DailySpend {
            day: *day,
            product_type: product.to_string(),
            usd: *usd,
        });
        days.collect()
    }

    fn milestone(usd: f64) -> SpendAlert {
        SpendAlert::Milestone {
            month: "2026-12".to_string(),
            usd,
        }
    }

    /// Each amount from the cent it is reached at, of this month's days alone.
    #[test]
    fn a_months_spend_passes_the_amounts() {
        for (usd, passed) in [
            (49.99, None),
            (50.0, Some(50.0)),
            (199.99, Some(50.0)),
            (200.0, Some(200.0)),
            (999.0, Some(500.0)),
            (1000.0, Some(1000.0)),
            (2500.0, Some(2500.0)),
            (90_000.0, Some(5000.0)),
        ] {
            let days = [(day(11, 30), 700.0), (day(12, 22), usd)];
            let month = spend_this_month(&spend("Logs", &days), now());
            let passed: Vec<SpendAlert> = passed.map(milestone).into_iter().collect();
            assert_eq!((month.usd, month.alerts), (usd, passed));
        }
        let mut both = spend("Logs", &[(day(12, 1), 20.0), (day(12, 2), f64::NAN)]);
        both.extend(spend("Traces", &[(day(12, 1), 15.0), (day(12, 2), 15.0)]));
        both.extend(spend("Metrics", &[(day(11, 28), 99.0), (day(12, 2), -5.0)]));
        let month = spend_this_month(&both, now());
        assert_eq!(month.usd, 50.0);
        assert_eq!(month.top_product.as_deref(), Some("Traces"));
        let nothing = spend_this_month(&[], now());
        assert_eq!((nothing.usd, nothing.alerts), (0.0, Vec::new()));
        assert_eq!(nothing.top_product, None);
    }

    /// A day is a sudden one next to the seven days before it, some of which may be last month's.
    #[test]
    fn a_sudden_day_costs_three_times_the_usual() {
        let week = |of: u32, usd: f64| -> Vec<(NaiveDate, f64)> {
            (of - 7..of).map(|at| (day(12, at), usd)).collect()
        };
        let sudden = |usd: f64, usual: f64| {
            let day = day(12, 22);
            Some(SpendAlert::Spike { day, usd, usual })
        };
        for (mut days, usd, spike) in [
            (week(22, 3.0), 12.0, sudden(12.0, 3.0)),
            (week(22, 3.0), 8.99, None),
            // Under $10 a day, or a dollar a day before it, nobody is told.
            (week(22, 1.0), 9.99, None),
            (week(22, 1.0), 10.0, sudden(10.0, 1.0)),
            (week(22, 0.99), 20.0, None),
            (week(22, 4.0), 11.99, None),
            // Two days do not say what is usual, and a day without any does not count.
            (vec![(day(12, 20), 3.0), (day(12, 21), 3.0)], 20.0, None),
            (
                vec![(day(12, 15), 2.0), (day(12, 18), 3.0), (day(12, 21), 4.0)],
                20.0,
                sudden(20.0, 3.0),
            ),
            (vec![(day(12, 14), 3.0), (day(12, 20), 3.0)], 20.0, None),
        ] {
            days.push((day(12, 22), usd));
            let month = spend_this_month(&spend("Logs", &days), now());
            let told: Vec<SpendAlert> = spike.into_iter().collect();
            assert_eq!(month.alerts, told, "{days:?}");
        }
        // The first day of a month is compared with the end of the one before.
        let turn = [
            (day(11, 28), 3.0),
            (day(11, 29), 3.0),
            (day(11, 30), 3.0),
            (day(12, 1), 60.0),
        ];
        let spike = SpendAlert::Spike {
            day: day(12, 1),
            usd: 60.0,
            usual: 3.0,
        };
        let month = spend_this_month(&spend("Logs", &turn), now());
        assert_eq!(month.alerts, [milestone(50.0), spike]);
    }

    /// Node's names, so that it and this server know of each other's (#17387).
    #[test]
    fn an_alert_is_noted_under_nodes_name() {
        let noted = |alert: SpendAlert| alert.note(Uuid::nil());
        let project = "00000000-0000-0000-0000-000000000000";
        assert_eq!(
            noted(milestone(2500.0)),
            (
                format!("Billing.TelemetrySpendAlert-milestone:{project}:2026-12:2500"),
                Duration::from_secs(3_888_000)
            )
        );
        let spike = SpendAlert::Spike {
            day: day(12, 2),
            usd: 12.0,
            usual: 3.0,
        };
        assert_eq!(
            noted(spike),
            (
                format!("Billing.TelemetrySpendAlert-spike:{project}:2026-12-02"),
                Duration::from_secs(1_209_600)
            )
        );
    }

    /// A project keeps years of usage: only what this month's alerts go by is read, from eight days
    /// before the month on, each day by when its usage was and not by how the day is written.
    #[tokio::test]
    async fn only_the_days_the_alerts_go_by_are_read() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'P', 'p')"#)
            .bind(project)
            .execute(&pool)
            .await?;
        let last_moment = ChronoDuration::hours(24) - ChronoDuration::milliseconds(1);
        for (at, product, usd) in [
            (start_of_day(day(11, 22)) + last_moment, "Logs", 1.0),
            (start_of_day(day(11, 23)), "Logs", 2.0),
            (start_of_day(day(12, 22)), "Logs", 4.0),
            (start_of_day(day(12, 22)) + last_moment, "Logs", 8.0),
            (start_of_day(day(12, 22)), "Traces", 16.0),
            (start_of_day(day(12, 22)), "Metrics", 0.0),
        ] {
            sqlx::query(
                r#"INSERT INTO "TelemetryUsageBilling"
                   (_id, version, "projectId", day, "productType", "dataIngestedInGB",
                    "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId", "createdAt")
                   VALUES ($1, 1, $2, 'Dec 22, 2026', $3, 1, $4::float8, true, $1, $5)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(product)
            .bind(usd)
            .bind(at)
            .execute(&pool)
            .await?;
        }
        let mut read = PgBillingStore::new(pool)
            .telemetry_spend(project, now())
            .await?;
        read.sort_by(|a, b| (a.day, &a.product_type).cmp(&(b.day, &b.product_type)));
        let mut expected = spend("Logs", &[(day(11, 23), 2.0), (day(12, 22), 12.0)]);
        expected.extend(spend("Traces", &[(day(12, 22), 16.0)]));
        assert_eq!(read, expected);
        Ok(())
    }
}

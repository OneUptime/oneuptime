//! The emails that tell a project's owners, and whoever pays for it, that its telemetry passed an
//! amount in a month or cost far more in a day than it usually does (Node's
//! `TelemetrySpendAlertService`): one for each amount and month, and one for each such day. Each
//! is written down as it is noted, and a job of its own tells it ([`TelemetrySpend`]).
//!
//! They go by the days the usage was just reported of. A day is reported once it is over, so a
//! month's last day is told of in the next month.

use super::*;
use chrono::{Datelike, Months, NaiveDate, SecondsFormat};
use ou_db_pg::owed_notices::take_reader;
use ou_db_pg::{project_people, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_budgets::words::{format_amount, grouped, to_fixed};
use ou_domain_core::telemetry_usage::resource_names;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_telemetry_jobs::telemetry_usage::staging::{
    start_of_day, TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS,
};
use ou_workers::catalog::JobDomain;
use ou_workers::cron::HandlerError;
use ou_workers::executors::support::failed;
use ou_workers::owed_notices::{Notice, Telling};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::fmt;
use std::ops::Range;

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

/// How long a sudden day stays told: longer than it is looked at.
const SPIKE_TOLD_FOR: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// The reader an alert has once it is noted as told, by itself or in another's email.
const NOTED: &str = "noted";

/// How much telemetry was ingested, and what it cost.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Volume {
    gb: f64,
    usd: f64,
}

impl fmt::Display for Volume {
    /// As the email writes it: "1.20 GB ($0.12)", "1,234.5 GB ($1,000.00)".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = if self.gb >= 100.0 { 1 } else { 2 };
        write!(f, "{} GB ({})", grouped(self.gb, digits), in_usd(self.usd))
    }
}

/// An amount as the email writes it: "$1,234.50".
fn in_usd(amount: f64) -> String {
    format_amount(amount, "USD")
}

/// What a product cost on one day.
#[derive(Debug, Clone, PartialEq)]
struct DailySpend {
    /// The day the usage is of, UTC.
    day: NaiveDate,
    product_type: String,
    volume: Volume,
}

/// What a service, a host or another source sent in a month.
#[derive(Debug, Clone, PartialEq)]
struct SourceSpend {
    id: String,
    /// What it was counted as: "OpenTelemetry", "Host".
    kind: Option<String>,
    volume: Volume,
}

/// What a source is, as the email calls it (`SERVICE_TYPE_LABELS`).
fn kind_in_words(kind: &str) -> &str {
    match kind {
        "OpenTelemetry" => "Service",
        "RealUserMonitor" => "RUM Application",
        "DockerHost" => "Docker Host",
        "PodmanHost" => "Podman Host",
        "KubernetesCluster" => "Kubernetes Cluster",
        "ProxmoxCluster" => "Proxmox Cluster",
        "OpenStackCloud" => "OpenStack Cloud",
        "CephCluster" => "Ceph Cluster",
        "StorageArray" => "Storage Array",
        "DockerSwarmCluster" => "Docker Swarm Cluster",
        "VMwareVCenter" => "vCenter",
        "XcpNgPool" => "XCP-ng Pool",
        "IoTDevice" => "IoT Fleet",
        "ServerlessFunction" => "Serverless Function",
        "CloudResource" => "Cloud Resource",
        "DatabaseServer" => "Database",
        "NetworkDevice" => "Network Device",
        "ScheduledMaintenance" => "Scheduled Maintenance",
        other => other,
    }
}

/// The sources that cost most, as the email lists them (`formatTopSourcesText`): by the name in
/// `names`, or by what they are.
fn sources_in_words(
    sources: &[SourceSpend],
    names: &HashMap<String, String>,
    project_id: Uuid,
) -> String {
    let project = project_id.to_string();
    let sources = sources.iter().map(|source| {
        // What belongs to no source is counted for the project itself.
        let is_unknown = source.kind.as_deref() == Some("Unknown") || source.id == project;
        let kind = source.kind.as_deref().map(kind_in_words);
        let name = match (names.get(&source.id), kind) {
            (Some(name), Some(kind)) => format!("{name} ({kind})"),
            (Some(name), None) => name.clone(),
            (None, _) if is_unknown => "Unknown Service".to_string(),
            (None, kind) => kind.unwrap_or(&source.id).to_string(),
        };
        format!("{name}: {}", source.volume)
    });
    sources.collect::<Vec<_>>().join(" · ")
}

/// What the people of a project are told of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SpendAlert {
    /// The telemetry of a month, named by its first day, passed an amount.
    Milestone { month: NaiveDate, usd: f64 },
    /// A day cost far more than `usual`, the average of the days before it.
    Spike {
        day: NaiveDate,
        usd: f64,
        usual: f64,
    },
}

/// An email's subject, its title and its first sentence.
#[derive(Debug, PartialEq)]
struct Words {
    subject: String,
    title: String,
    summary: String,
}

impl SpendAlert {
    /// The first day of the month it is about.
    fn month(&self) -> NaiveDate {
        match self {
            Self::Milestone { month, .. } => *month,
            Self::Spike { day, .. } => month_of(*day),
        }
    }

    /// The name it is noted under as told, and for how long it is in the cache: Node's, so that it
    /// and this server know of each other's.
    fn note(&self, project_id: Uuid) -> (String, Duration) {
        const NAMESPACE: &str = "Billing.TelemetrySpendAlert";
        match self {
            Self::Milestone { month, usd } => (
                format!(
                    "{NAMESPACE}-milestone:{project_id}:{}:{usd}",
                    month.format("%Y-%m")
                ),
                MILESTONE_TOLD_FOR,
            ),
            Self::Spike { day, .. } => (
                format!("{NAMESPACE}-spike:{project_id}:{day}"),
                SPIKE_TOLD_FOR,
            ),
        }
    }

    /// What it is told as on `today` to the people of `project`, which spent `month_usd` in the
    /// month.
    fn in_words(&self, project: &str, month_usd: f64, today: NaiveDate) -> Words {
        match self {
            Self::Milestone { month, usd } => {
                let (passed, spent) = (format!("${}", grouped(*usd, 0)), in_usd(month_usd));
                let when = if *month == month_of(today) {
                    "this month"
                } else {
                    "last month"
                };
                let month = month.format("%Y-%m");
                Words {
                    subject: format!("[Telemetry Spend Alert] {project} crossed {passed} {when}"),
                    title: format!("Telemetry spend crossed {passed} {when}"),
                    summary: format!("Your \"{project}\" project's metered telemetry spend for {month} has reached {spent}, crossing the {passed} alert milestone."),
                }
            }
            Self::Spike { day, usd, usual } => {
                let (spent, times) = (in_usd(*usd), to_fixed(usd / usual, 1));
                let usual = in_usd(*usual);
                Words {
                    subject: format!("[Telemetry Spend Spike] {project} daily telemetry spend reached {spent}"),
                    title: format!("Daily telemetry spend spiked ({times}x recent average)"),
                    summary: format!("Your \"{project}\" project's metered telemetry spend on {day} UTC reached {spent}, {times}x your recent daily average of {usual}."),
                }
            }
        }
    }
}

/// What a project's telemetry cost in a month.
#[derive(Debug, PartialEq)]
struct MonthlySpend {
    /// The month's first day.
    month: NaiveDate,
    usd: f64,
    /// The latest day that cost something, and what it cost.
    latest_day: (NaiveDate, f64),
    /// The product that cost most.
    top_product: (String, Volume),
    /// What there is to tell, what matters most first: the highest amount passed, then the latest
    /// day if it was a sudden one.
    alerts: Vec<SpendAlert>,
}

/// The first day of the month of `day`.
fn month_of(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

/// The days a report at `now` goes back to: the week before today.
fn days_reported(now: DateTime<Utc>) -> Range<NaiveDate> {
    let today = now.date_naive();
    today - ChronoDuration::days(TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS)..today
}

/// The months of `days`, by their first days, the older one first.
fn months_of(days: &Range<NaiveDate>) -> Vec<NaiveDate> {
    let last = days.end - ChronoDuration::days(1);
    let mut months = vec![month_of(days.start), month_of(last)];
    months.dedup();
    months
}

/// What `spend` comes to in `month`, if that cost something (`evaluateTelemetrySpendAlert`). Its
/// latest day is told as a sudden one only while a report goes back to it, being one of
/// `reported`.
fn spend_in_month(
    spend: &[DailySpend],
    month: NaiveDate,
    reported: &Range<NaiveDate>,
) -> Option<MonthlySpend> {
    let is_in_month = |day: &NaiveDate| month_of(*day) == month;
    let mut by_day: BTreeMap<NaiveDate, f64> = BTreeMap::new();
    let mut by_product: BTreeMap<&str, Volume> = BTreeMap::new();
    let mut usd = 0.0;
    for spent in spend {
        let volume = spent.volume;
        if !volume.usd.is_finite() || volume.usd <= 0.0 {
            continue;
        }
        *by_day.entry(spent.day).or_default() += volume.usd;
        if is_in_month(&spent.day) {
            usd += volume.usd;
            let product = by_product.entry(&spent.product_type).or_default();
            product.gb += volume.gb;
            product.usd += volume.usd;
        }
    }
    let (latest_day, latest_usd) = by_day.iter().rfind(|(day, _)| is_in_month(day))?;
    let products = by_product.into_iter();
    let (product, volume) = products.max_by(|a, b| a.1.usd.total_cmp(&b.1.usd))?;

    let milestone = MILESTONES_USD.into_iter().rfind(|amount| usd >= *amount);
    let milestone = milestone.map(|usd| SpendAlert::Milestone { month, usd });
    let window = *latest_day - ChronoDuration::days(BASELINE_WINDOW_DAYS)..*latest_day;
    let before: Vec<f64> = by_day.range(window).map(|(_, usd)| *usd).collect();
    let usual = before.iter().sum::<f64>() / before.len() as f64;
    let is_sudden = reported.contains(latest_day)
        && before.len() >= SPIKE_MIN_BASELINE_DAYS
        && *latest_usd >= SPIKE_MIN_DAILY_USD
        && usual >= SPIKE_MIN_BASELINE_USD
        && *latest_usd >= usual * SPIKE_MULTIPLIER;
    let spike = is_sudden.then_some(SpendAlert::Spike {
        day: *latest_day,
        usd: *latest_usd,
        usual,
    });
    Some(MonthlySpend {
        month,
        usd,
        latest_day: (*latest_day, *latest_usd),
        top_product: (product.to_string(), volume),
        alerts: milestone.into_iter().chain(spike).collect(),
    })
}

/// Whom what a project spends is told.
struct ToldOfSpend {
    project_name: String,
    /// Its owners, and where each of them is emailed.
    owners: Vec<(Uuid, String)>,
    /// The other addresses its bills go to.
    billed_at: Vec<String>,
}

/// Who is told what a project spends: its owners, then the addresses its bills go to, each address
/// once. None of a project that is gone.
async fn told_of_spend(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<ToldOfSpend>, String> {
    let project: Option<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT name, "financeAccountingEmail" FROM "Project"
           WHERE _id = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(billing_err_str)?;
    let Some((project_name, billed_at)) = project else {
        return Ok(None);
    };
    let people = project_people::owners(service, project_id).await;
    let mut owners: Vec<(Uuid, String)> = Vec::new();
    for person in people.map_err(|err| err.to_string())? {
        let address = person.email.unwrap_or_default().trim().to_lowercase();
        if !address.is_empty() && !owners.iter().any(|(_, known)| *known == address) {
            owners.push((person.id, address));
        }
    }
    let mut billed_at = parse_email_list(billed_at.as_deref().unwrap_or_default());
    billed_at.retain(|address| !owners.iter().any(|(_, known)| known == address));
    Ok(Some(ToldOfSpend {
        project_name,
        owners,
        billed_at,
    }))
}

/// What the people of a project are owed: the alert, and what the month cost when they read it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TelemetrySpend {
    project_id: Uuid,
    alert: SpendAlert,
    /// The day of the report that noted it.
    noted_on: NaiveDate,
}

#[async_trait]
impl Notice for TelemetrySpend {
    const JOB: &'static str = "Project:TellWhatItsTelemetryCosts";
    const DOMAIN: JobDomain = JobDomain::EnterpriseBilling;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let (project_id, month) = (self.project_id, self.alert.month());
        let told = told_of_spend(&deps.service, &deps.pool, project_id).await;
        let Some(told) = told.map_err(HandlerError::Failed)? else {
            return Ok(());
        };
        let store = PgBillingStore::new(deps.pool.clone());
        let days = store.telemetry_spend(project_id, month).await;
        let today = self.noted_on + telling.waited();
        let reported = days_reported(start_of_day(today));
        let Some(spend) = spend_in_month(&days.map_err(failed)?, month, &reported) else {
            return Ok(());
        };
        // An amount the month has passed another since: that one is told by itself.
        let is_amount = matches!(self.alert, SpendAlert::Milestone { .. });
        if is_amount && !spend.alerts.contains(&self.alert) {
            return Ok(());
        }
        let sources = store.dearest_sources(project_id, month).await;
        let sources = sources.map_err(failed)?;
        let named: Vec<(&str, Option<&str>)> = sources
            .iter()
            .map(|source| (source.id.as_str(), source.kind.as_deref()))
            .collect();
        let root = InteractionProps::root();
        let names = resource_names(&deps.service, &deps.pool, project_id, &named, &root).await;
        let words = self.alert.in_words(&told.project_name, spend.usd, today);
        let (day, day_usd) = spend.latest_day;
        let (product, volume) = spend.top_product;
        let dashboard = DashboardUrl::from_env(&deps.env);
        let settings = |page: &str| dashboard.add_route(&format!("{project_id}/settings/{page}"));
        let vars = [
            ("projectName", told.project_name),
            ("title", words.title),
            ("summary", words.summary),
            ("monthToDateSpend", in_usd(spend.usd)),
            ("latestDaySpend", format!("{} ({day} UTC)", in_usd(day_usd))),
            ("topSignal", format!("{product}: {volume}")),
            ("topSources", sources_in_words(&sources, &names, project_id)),
            ("usageLink", settings("usage-history")),
            ("billingLink", settings("billing")),
        ];
        let vars = vars.map(|(name, value)| (name.to_string(), Value::String(value)));
        let envelope = EmailEnvelope {
            subject: words.subject,
            is_subject_literal: true,
            template_type: Some("TelemetrySpendAlert.hbs".to_string()),
            vars: vars.into_iter().collect(),
            ..EmailEnvelope::default()
        };
        for (owner, address) in &told.owners {
            telling
                .email_person(project_id, *owner, address, envelope.clone())
                .await;
        }
        for address in &told.billed_at {
            telling
                .email_address(project_id, address, envelope.clone())
                .await;
        }
        Ok(())
    }
}

impl PgBillingStore {
    /// What a project's telemetry cost on each day from the beginning of `month` on, and on the
    /// days its first day is compared with. A day's usage is dated at its first moment.
    async fn telemetry_spend(
        &self,
        project_id: Uuid,
        month: NaiveDate,
    ) -> Result<Vec<DailySpend>, sqlx::Error> {
        let from = start_of_day(month) - ChronoDuration::days(BASELINE_WINDOW_DAYS + 1);
        let spend: Vec<(NaiveDate, String, f64, f64)> = sqlx::query_as(
            r#"SELECT ("createdAt" AT TIME ZONE 'UTC')::date, "productType",
                      SUM("dataIngestedInGB")::float8, SUM("totalCostInUSD")::float8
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
            .map(|(day, product_type, gb, usd)| DailySpend {
                day,
                product_type,
                volume: Volume { gb, usd },
            });
        Ok(spend.collect())
    }

    /// The three sources whose telemetry cost a project most in `month`.
    async fn dearest_sources(
        &self,
        project_id: Uuid,
        month: NaiveDate,
    ) -> Result<Vec<SourceSpend>, sqlx::Error> {
        let sources: Vec<(String, Option<String>, f64, f64)> = sqlx::query_as(
            r#"SELECT "primaryEntityId"::text, MAX(NULLIF("primaryEntityType", '')),
                      SUM("dataIngestedInGB")::float8, SUM("totalCostInUSD")::float8
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1 AND "createdAt" >= $2 AND "createdAt" < $3
                 AND "totalCostInUSD" > 0 AND "deletedAt" IS NULL
               GROUP BY 1
               ORDER BY 4 DESC, 1
               LIMIT 3"#,
        )
        .bind(project_id)
        .bind(start_of_day(month))
        .bind(start_of_day(month + Months::new(1)))
        .fetch_all(&self.pool)
        .await?;
        let sources = sources.into_iter().map(|(id, kind, gb, usd)| SourceSpend {
            id,
            kind,
            volume: Volume { gb, usd },
        });
        Ok(sources.collect())
    }

    /// Owes a project's people what its telemetry cost, when there is something to tell of it that
    /// nobody was told before (`evaluateAndNotify`): how many emails each of them is owed. Looked
    /// at are the months of the days a report at `now` goes back to, which are two in a month's
    /// first week.
    pub async fn owe_telemetry_spend_alerts(
        &self,
        project_id: Uuid,
        cache: &dyn CacheBackend,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let reported = days_reported(now);
        let days = self.telemetry_spend(project_id, month_of(reported.start));
        let days = days.await.map_err(billing_err_str)?;
        let mut owed = 0;
        for month in months_of(&reported) {
            let spend = spend_in_month(&days, month, &reported);
            let alerts = spend.map(|spend| spend.alerts).unwrap_or_default();
            let owes = self.owe_first_untold(project_id, alerts, cache, now);
            owed += u64::from(owes.await?);
        }
        Ok(owed)
    }

    /// Owes a project's people the first of `alerts` that nobody was told of, and notes every one
    /// of them as told with it, both or neither: one email covers a day that passes an amount and
    /// is a sudden one. Whether it owes one.
    async fn owe_first_untold(
        &self,
        project_id: Uuid,
        alerts: Vec<SpendAlert>,
        cache: &dyn CacheBackend,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        if alerts.is_empty() {
            return Ok(false);
        }
        // Nobody to tell is no reason to note it: somebody may come.
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let told = told_of_spend(&service, &self.pool, project_id).await?;
        if told.is_none_or(|told| told.owners.is_empty() && told.billed_at.is_empty()) {
            return Ok(false);
        }
        // What Node told is in the cache alone. While that cannot say it, nothing is told.
        let mut told_by_node = Vec::new();
        for alert in &alerts {
            match cache.get(&alert.note(project_id).0).await {
                Ok(note) => told_by_node.push(note.is_some()),
                Err(err) => {
                    tracing::warn!(
                        "TelemetrySpendAlert: could not find out whether the people of project {project_id} were told what its telemetry costs, so they are not told now: {err}"
                    );
                    return Ok(false);
                }
            }
        }
        let owed = self.note_and_owe(project_id, &alerts, &told_by_node, now);
        let owed = owed.await.map_err(billing_err_str)?;
        let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        for alert in &alerts {
            let (key, told_for) = alert.note(project_id);
            if let Err(err) = cache.set(&key, at.clone(), told_for).await {
                tracing::warn!(
                    "TelemetrySpendAlert: a server that still runs Node may tell the people of project {project_id} again what its telemetry costs: {err}"
                );
            }
        }
        Ok(owed)
    }

    /// Notes each of `alerts` and writes the first one down that was not noted yet and is none
    /// that Node told: of the servers that report at the same moment one does.
    async fn note_and_owe(
        &self,
        project_id: Uuid,
        alerts: &[SpendAlert],
        told_by_node: &[bool],
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        let mut owed = None;
        for (alert, is_told) in alerts.iter().zip(told_by_node) {
            let (name, _) = alert.note(project_id);
            let is_new = take_reader(&mut *transaction, &name, NOTED).await?;
            if is_new && !is_told && owed.is_none() {
                let alert = TelemetrySpend {
                    project_id,
                    alert: alert.clone(),
                    noted_on: now.date_naive(),
                };
                owed = Some(alert.owed(name));
            }
        }
        if let Some(owed) = &owed {
            owed.write_on(&mut transaction).await?;
        }
        transaction.commit().await?;
        Ok(owed.is_some())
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

    /// What `spend` comes to in December, as the report of the morning after the 22nd sees it.
    fn in_december(spend: &[DailySpend]) -> Option<MonthlySpend> {
        let morning = start_of_day(day(12, 23)) + ChronoDuration::hours(8);
        spend_in_month(spend, day(12, 1), &days_reported(morning))
    }

    /// What a product cost on each of `days`, at ten gigabytes a dollar.
    fn spend(product: &str, days: &[(NaiveDate, f64)]) -> Vec<DailySpend> {
        let days = days.iter().map(|(day, usd)| DailySpend {
            day: *day,
            product_type: product.to_string(),
            volume: at_ten_gb_a_dollar(*usd),
        });
        days.collect()
    }

    fn at_ten_gb_a_dollar(usd: f64) -> Volume {
        let gb = usd * 10.0;
        Volume { gb, usd }
    }

    fn milestone(usd: f64) -> SpendAlert {
        let month = day(12, 1);
        SpendAlert::Milestone { month, usd }
    }

    /// A report goes back to the week before it, whose days are of two months in the first week
    /// of one: the last day of a month is reported in the next (#17595).
    #[test]
    fn a_month_is_looked_at_until_a_week_after_it() {
        let first_of =
            |year: i32, month: u32| NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_default();
        let (november, december) = (first_of(2026, 11), first_of(2026, 12));
        let january = first_of(2027, 1);
        for (today, months) in [
            (december, vec![november]),
            (day(12, 2), vec![november, december]),
            (day(12, 7), vec![november, december]),
            (day(12, 8), vec![december]),
            (day(12, 31), vec![december]),
            (january, vec![december]),
        ] {
            let days = days_reported(start_of_day(today) + ChronoDuration::hours(8));
            assert_eq!(months_of(&days), months, "{today}");
        }
    }

    /// Each amount from the cent it is reached at, of the month's days alone.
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
            let month = MonthlySpend {
                month: day(12, 1),
                usd,
                latest_day: (day(12, 22), usd),
                top_product: ("Logs".to_string(), at_ten_gb_a_dollar(usd)),
                alerts: passed.map(milestone).into_iter().collect(),
            };
            assert_eq!(in_december(&spend("Logs", &days)), Some(month));
        }
        let mut both = spend("Logs", &[(day(12, 1), 20.0), (day(12, 3), f64::NAN)]);
        both.extend(spend("Traces", &[(day(12, 1), 15.0), (day(12, 2), 15.0)]));
        both.extend(spend("Metrics", &[(day(11, 28), 99.0), (day(12, 3), -5.0)]));
        let month = MonthlySpend {
            month: day(12, 1),
            usd: 50.0,
            latest_day: (day(12, 2), 15.0),
            top_product: ("Traces".to_string(), at_ten_gb_a_dollar(30.0)),
            alerts: vec![milestone(50.0)],
        };
        assert_eq!(in_december(&both), Some(month));
        assert_eq!(in_december(&spend("Logs", &[(day(11, 30), 700.0)])), None);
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
        let alerts = |days: &[(NaiveDate, f64)]| {
            let month = in_december(&spend("Logs", days));
            month.map(|month| month.alerts).unwrap_or_default()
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
            let told: Vec<SpendAlert> = spike.into_iter().collect();
            assert_eq!(alerts(&days), told, "{days:?}");
        }
        // The first day of a month is compared with the end of the one before. It is told as a
        // sudden one for a week, and not again once it is forgotten that it was (#17595).
        let turn = [
            (day(11, 28), 3.0),
            (day(11, 29), 3.0),
            (day(11, 30), 3.0),
            (day(12, 1), 60.0),
        ];
        let turn = spend("Logs", &turn);
        let alerts_on = |today: NaiveDate| {
            let month = spend_in_month(&turn, day(12, 1), &days_reported(start_of_day(today)));
            month.map(|month| month.alerts).unwrap_or_default()
        };
        let spike = SpendAlert::Spike {
            day: day(12, 1),
            usd: 60.0,
            usual: 3.0,
        };
        let both = [milestone(50.0), spike];
        assert_eq!(alerts_on(day(12, 2)), both);
        assert_eq!(alerts_on(day(12, 8)), both);
        assert_eq!(alerts_on(day(12, 9)), [milestone(50.0)]);
    }

    /// Node's subjects, titles and sentences. An amount of the month before is told as last
    /// month's.
    #[test]
    fn an_alert_is_told_in_nodes_words() {
        let last_of_december = day(12, 31);
        let first_of_january = last_of_december + ChronoDuration::days(1);
        let told_later = milestone(1000.0).in_words("Acme", 1234.5, first_of_january);
        assert_eq!(
            told_later.subject,
            "[Telemetry Spend Alert] Acme crossed $1,000 last month"
        );
        assert_eq!(
            told_later.title,
            "Telemetry spend crossed $1,000 last month"
        );
        let told = milestone(1000.0).in_words("Acme", 1234.5, last_of_december);
        assert_eq!(told.summary, told_later.summary);
        assert_eq!(
            told,
            Words {
                subject: "[Telemetry Spend Alert] Acme crossed $1,000 this month".to_string(),
                title: "Telemetry spend crossed $1,000 this month".to_string(),
                summary: "Your \"Acme\" project's metered telemetry spend for 2026-12 has reached $1,234.50, crossing the $1,000 alert milestone.".to_string(),
            }
        );
        let spike = SpendAlert::Spike {
            day: day(12, 22),
            usd: 1012.0,
            usual: 235.0,
        };
        assert_eq!(
            spike.in_words("Acme", 1234.5, first_of_january),
            Words {
                subject: "[Telemetry Spend Spike] Acme daily telemetry spend reached $1,012.00".to_string(),
                title: "Daily telemetry spend spiked (4.3x recent average)".to_string(),
                summary: "Your \"Acme\" project's metered telemetry spend on 2026-12-22 UTC reached $1,012.00, 4.3x your recent daily average of $235.00.".to_string(),
            }
        );
    }

    /// A source goes by its name and by what it is; one without a name by what it is; and what
    /// belongs to none by that. The texts are what Node wrote.
    #[test]
    fn a_source_goes_by_its_name_or_by_what_it_is() {
        let project = Uuid::nil();
        for (id, kind, gb, usd, written) in [
            (
                "named",
                Some("Host"),
                250.45,
                120.5,
                "srv03 (Host): 250.5 GB ($120.50)",
            ),
            ("named", None, 0.004, 0.0, "srv03: 0.00 GB ($0.00)"),
            (
                "other",
                Some("Unknown"),
                12.34,
                4.2,
                "Unknown Service: 12.34 GB ($4.20)",
            ),
            (
                "00000000-0000-0000-0000-000000000000",
                Some("RealUserMonitor"),
                99.99,
                1.0,
                "Unknown Service: 99.99 GB ($1.00)",
            ),
            (
                "gone",
                Some("KubernetesCluster"),
                5.0,
                1.5,
                "Kubernetes Cluster: 5.00 GB ($1.50)",
            ),
            ("gone", None, 1234.5, 1000.0, "gone: 1,234.5 GB ($1,000.00)"),
        ] {
            let source = SourceSpend {
                id: id.to_string(),
                kind: kind.map(str::to_string),
                volume: Volume { gb, usd },
            };
            let names = HashMap::from([("named".to_string(), "srv03".to_string())]);
            let two = [source.clone(), source];
            let written = format!("{written} · {written}");
            assert_eq!(sources_in_words(&two, &names, project), written);
        }
        for (kind, words) in [
            ("OpenTelemetry", "Service"),
            ("RealUserMonitor", "RUM Application"),
            ("DockerHost", "Docker Host"),
            ("PodmanHost", "Podman Host"),
            ("KubernetesCluster", "Kubernetes Cluster"),
            ("ProxmoxCluster", "Proxmox Cluster"),
            ("OpenStackCloud", "OpenStack Cloud"),
            ("CephCluster", "Ceph Cluster"),
            ("StorageArray", "Storage Array"),
            ("DockerSwarmCluster", "Docker Swarm Cluster"),
            ("VMwareVCenter", "vCenter"),
            ("XcpNgPool", "XCP-ng Pool"),
            ("IoTDevice", "IoT Fleet"),
            ("ServerlessFunction", "Serverless Function"),
            ("CloudResource", "Cloud Resource"),
            ("DatabaseServer", "Database"),
            ("NetworkDevice", "Network Device"),
            ("ScheduledMaintenance", "Scheduled Maintenance"),
            ("Host", "Host"),
        ] {
            assert_eq!(kind_in_words(kind), words);
        }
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

    /// A project keeps years of usage: only what a month's alerts go by is read, from eight days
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
                   VALUES ($1, 1, $2, 'Dec 22, 2026', $3, $4::float8 * 10, $4::float8, true, $1, $5)"#,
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
            .telemetry_spend(project, day(12, 1))
            .await?;
        read.sort_by(|a, b| (a.day, &a.product_type).cmp(&(b.day, &b.product_type)));
        let mut expected = spend("Logs", &[(day(11, 23), 2.0), (day(12, 22), 12.0)]);
        expected.extend(spend("Traces", &[(day(12, 22), 16.0)]));
        assert_eq!(read, expected);
        Ok(())
    }
}

//! The daily report of metered usage: a pass over every project that outlives its runs (Node's
//! `MeteredReportPass`, #12340).
//!
//! Once a day every project's metered usage - its telemetry, staged first, and its active
//! monitors - is reported to the payment provider. On OneUptime Cloud that takes hours. So the
//! job runs every hour, and where the pass is - when it began, the last project it finished,
//! whether it is done - is kept in Valkey. A run carries on after that project, starts no project
//! once its own time is up, and leaves the rest to the next run. A new pass begins once the last
//! one is done, on a later pass day: days begin at 08:00 UTC, so a day's telemetry has had the
//! night to arrive before it is staged.
//!
//! A project made to wait half way, and a pass Valkey lost, are reported again from the start.
//! Nothing is billed twice for it: a day that was staged is found staged, and usage that was
//! charged is claimed. Usage a run claimed and nobody knows was charged is seen to first
//! (`unanswered_reports`).

use super::telemetry_usage::TelemetryReport;
use super::*;
use futures::stream::{self, StreamExt};
use ou_cache::redis_semaphore::HeldLock;
use ou_workers::execution::JobDeadline;
use sqlx::AssertSqlSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

/// The plans a project's usage is reported on, in this order (`METERED_PLANS_IN_REPORT_ORDER`).
const PLANS_IN_REPORT_ORDER: [ProductType; 7] = [
    ProductType::Logs,
    ProductType::Metrics,
    ProductType::Traces,
    ProductType::ActiveMonitoring,
    ProductType::Profiles,
    ProductType::SessionReplay,
    ProductType::SecurityEvents,
];

/// How many projects the pass reads at once.
const PAGE_SIZE: usize = 500;

/// The hour of the day, UTC, a pass day begins at: the one the daily jobs run at.
const PASS_DAY_STARTS_AT_HOUR: i64 = 8;

/// How long the run's lock lasts once a server that died stopped keeping it.
const LOCK_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How often the run's lock is kept.
const LOCK_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// The projects the pass reports after `$1`: those with a plan whose subscriptions are both
/// active, one of `$2`, or not known. One with an unpaid subscription is reported once it is
/// active again (`getMeteredReportProjectQuery`).
const REPORTED_PROJECTS_SQL: &str = r#"FROM "Project"
    WHERE "deletedAt" IS NULL AND _id > $1 AND "paymentProviderPlanId" IS NOT NULL
      AND ("paymentProviderSubscriptionStatus" IS NULL
           OR "paymentProviderSubscriptionStatus" = ANY($2::text[]))
      AND ("paymentProviderMeteredSubscriptionStatus" IS NULL
           OR "paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))"#;

/// One run of the report.
pub(super) struct ReportRun<'a> {
    /// Who is told of the usage.
    pub(super) usage: UsageReporting<'a>,
    cache: Option<&'a dyn CacheBackend>,
    mailer: Option<&'a dyn BillingMailer>,
    dashboard_url: &'a str,
    tuning: MeteredReportTuning,
    deadline: &'a JobDeadline,
    lock: &'a HeldLock,
    started_at: DateTime<Utc>,
    since: Instant,
    /// Usage rows charged so far.
    pub(super) rows_charged: AtomicU64,
    /// Whether the run leaves a report the payment provider never answered.
    leaves_unanswered: AtomicBool,
}

impl ReportRun<'_> {
    /// The time now, by the clock the run was started with.
    pub(super) fn now(&self) -> DateTime<Utc> {
        self.started_at + ChronoDuration::from_std(self.since.elapsed()).unwrap_or_default()
    }

    /// Whether the run is made to stop: its time limit passed, or it lost its lock. A project in
    /// flight then stops before its next plan.
    pub(super) fn must_stop(&self) -> bool {
        self.deadline.has_passed() || !self.lock.is_acquired()
    }

    /// Whether the run may start another project.
    pub(super) fn may_start_project(&self) -> bool {
        !self.must_stop() && self.since.elapsed() < self.tuning.run_budget
    }

    /// How many projects are reported at once.
    pub(super) fn concurrency(&self) -> usize {
        self.tuning.concurrency.max(1)
    }

    /// Remembers that a report the payment provider never answered is left to the next run.
    pub(super) fn leave_unanswered(&self) {
        self.leaves_unanswered.store(true, Ordering::Relaxed);
    }
}

/// What a run knows of a project's payment setup (Node's `MeteredReportAuthorization`): read once
/// for all of its plans, and again only once it is a minute old.
struct PaymentSetup {
    read_at: DateTime<Utc>,
    /// None when the project may not incur usage charges.
    live: Option<LiveUsageAuthorization>,
    /// When its telemetry starts to be billed. While that cannot be read, its usage is staged and
    /// none of it is charged.
    billing_start: Result<Option<DateTime<Utc>>, String>,
}

/// The pass day `at` belongs to (`getPassDay`).
fn pass_day(at: DateTime<Utc>) -> chrono::NaiveDate {
    (at - ChronoDuration::hours(PASS_DAY_STARTS_AT_HOUR)).date_naive()
}

/// Takes the run's own lock, or nothing when another run holds it. The job runner keeps two runs
/// apart too, but gives up on one that is past its time while a plan of it may still be charging.
async fn take_run_lock(semaphore: &Semaphore) -> Result<Option<HeldLock>, String> {
    let request = LockRequest {
        namespace: METERED_REPORT_LOCK_NAMESPACE.to_string(),
        key: METERED_REPORT_LOCK_KEY.to_string(),
        lock_timeout: Some(LOCK_TIMEOUT),
        acquire_attempts_limit: Some(1),
        refresh_interval: Some(LOCK_REFRESH_INTERVAL),
        ..LockRequest::default()
    };
    match semaphore.lock(request).await {
        Ok(lock) => Ok(Some(lock)),
        Err(err) if err.is_timeout() => Ok(None),
        Err(err) => Err(format!(
            "{METERED_REPORT_LOCK_KEY}: could not take the run's lock in Valkey, so this run did none of its work: {err}"
        )),
    }
}

/// Where the pass is: none when there is none, or when what is kept is not one.
async fn read_pass(
    cache: Option<&dyn CacheBackend>,
) -> Result<Option<MeteredReportPassState>, String> {
    let kept = match cache {
        Some(cache) => cache.get(METERED_REPORT_PASS_KEY).await,
        None => Ok(None),
    };
    let Some(kept) = kept.map_err(billing_err_str)? else {
        return Ok(None);
    };
    let pass = serde_json::from_str(&kept);
    if pass.is_err() {
        tracing::warn!(
            "{METERED_REPORT_LOCK_KEY}: the kept pass could not be read ({kept}); starting a new one."
        );
    }
    Ok(pass.ok())
}

/// Keeps where the pass is. A save that does not land only means that the next run reports a few
/// projects again.
async fn save_pass(cache: Option<&dyn CacheBackend>, pass: &MeteredReportPassState) {
    let (Some(cache), Ok(encoded)) = (cache, serde_json::to_string(pass)) else {
        return;
    };
    let ttl = Duration::from_secs(PASS_CURSOR_TTL_SECS);
    if let Err(err) = cache.set(METERED_REPORT_PASS_KEY, encoded, ttl).await {
        tracing::warn!(
            "{METERED_REPORT_LOCK_KEY}: could not save how far the pass got; the next run may report a few projects again: {err}"
        );
    }
}

impl PgBillingStore {
    /// `MeteredPlan:ReportTelemetryMeteredPlan` with no limit to its time and nobody to alert.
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

    /// The same, telling `mailer` of the projects whose telemetry costs more than they may expect.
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
            &JobDeadline::none(),
        )
        .await
    }

    /// Runs `MeteredPlan:ReportTelemetryMeteredPlan`, and answers how many usage rows it charged:
    /// nothing on a server without billing, or while another run has the pass. Fails when Valkey
    /// could not be asked for the run's lock, as two runs could charge a project at once.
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
        deadline: &JobDeadline,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            return Ok(0);
        };
        let Some(lock) = take_run_lock(semaphore).await? else {
            tracing::debug!(
                "{METERED_REPORT_LOCK_KEY}: a run is already reporting usage; skipping this one."
            );
            return Ok(0);
        };
        let pacer = Arc::new(PaymentProviderWritePacer::new(tuning.stripe_min_interval));
        let pace = move || -> UsageWriteFuture {
            let pacer = Arc::clone(&pacer);
            Box::pin(async move {
                pacer.before_write().await;
                Ok(())
            })
        };
        let run = ReportRun {
            usage: UsageReporting {
                billing_service,
                provider: provider.as_ref(),
                payg,
                before_usage_write: Some(&pace),
            },
            cache,
            mailer,
            dashboard_url,
            tuning,
            deadline,
            lock: &lock,
            started_at: now,
            since: Instant::now(),
            rows_charged: AtomicU64::new(0),
            leaves_unanswered: AtomicBool::new(false),
        };
        let reported = self.carry_pass_on(&run, start_pass_when_done).await;
        // One that could not be given back lapses on its own.
        let _ = semaphore.release(&lock).await;
        reported.map(|()| run.rows_charged.load(Ordering::Relaxed))
    }

    /// Carries the pass on, or starts one when it is due (`MeteredReportPass.run`).
    async fn carry_pass_on(
        &self,
        run: &ReportRun<'_>,
        start_pass_when_done: bool,
    ) -> Result<(), String> {
        let kept = match read_pass(run.cache).await {
            Ok(kept) => kept,
            Err(err) => {
                log_billing_error(&format!(
                    "{METERED_REPORT_LOCK_KEY}: could not read where the pass is; this run reports nothing, the next one tries again: {err}"
                ));
                return Ok(());
            }
        };
        let mut pass = match kept {
            Some(pass) if pass.completed_at.is_none() => pass,
            Some(mut done)
                if !start_pass_when_done
                    && pass_day(run.started_at) <= pass_day(done.started_at) =>
            {
                set_billing_metered_report_pass_projects_left(0);
                if done.has_unanswered_reports {
                    self.send_unanswered_reports(run).await;
                    done.has_unanswered_reports = run.leaves_unanswered.load(Ordering::Relaxed);
                    save_pass(run.cache, &done).await;
                }
                return Ok(());
            }
            _ => {
                let pass = MeteredReportPassState {
                    started_at: run.started_at,
                    after_project_id: None,
                    completed_at: None,
                    projects_reported: 0,
                    has_unanswered_reports: false,
                };
                count_billing_metered_report_pass_started();
                save_pass(run.cache, &pass).await;
                pass
            }
        };

        self.send_unanswered_reports(run).await;
        let worked = self.report_pages(run, &mut pass).await;
        pass.has_unanswered_reports = run.leaves_unanswered.load(Ordering::Relaxed);
        let is_done = matches!(worked, Ok(true));
        if is_done {
            let done_at = run.now();
            pass.completed_at = Some(done_at);
            let took = (done_at - pass.started_at).num_milliseconds() as f64 / 1000.0;
            record_billing_metered_report_pass_finished(took);
        }
        // How far it got, even when a page could not be read.
        save_pass(run.cache, &pass).await;
        worked?;
        let left = match is_done {
            true => Ok(0),
            false => self.count_projects_left(pass.after_project_id).await,
        };
        if let Ok(left) = left {
            set_billing_metered_report_pass_projects_left(u64::try_from(left).unwrap_or(0));
        }
        Ok(())
    }

    /// Reports the projects after the last one the pass finished, a page at a time, for as long as
    /// the run may start one. Whether the pass is done.
    async fn report_pages(
        &self,
        run: &ReportRun<'_>,
        pass: &mut MeteredReportPassState,
    ) -> Result<bool, String> {
        let mut saved = Instant::now();
        loop {
            // Read before the run's time is checked: one whose time ran out just as it reported
            // the last project still finds the pass done.
            let page = self.read_project_page(pass.after_project_id).await?;
            if page.is_empty() {
                return Ok(true);
            }
            if !run.may_start_project() || !self.report_page(run, pass, &page, &mut saved).await {
                return Ok(false);
            }
            if page.len() < PAGE_SIZE {
                return Ok(true);
            }
        }
    }

    /// The next projects of the pass, in id order (`readMeteredReportProjectPage`).
    async fn read_project_page(&self, after: Option<Uuid>) -> Result<Vec<Uuid>, String> {
        sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT _id {REPORTED_PROJECTS_SQL} ORDER BY _id ASC LIMIT {PAGE_SIZE}"
        )))
        .bind(after.unwrap_or_else(Uuid::nil))
        .bind(ACTIVE_SUBSCRIPTION_STATUSES)
        .fetch_all(&self.pool)
        .await
        .map_err(billing_err_str)
    }

    /// How many projects the pass has left (`countMeteredReportProjectsLeft`).
    async fn count_projects_left(&self, after: Option<Uuid>) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT COUNT(*) {REPORTED_PROJECTS_SQL}"
        )))
        .bind(after.unwrap_or_else(Uuid::nil))
        .bind(ACTIVE_SUBSCRIPTION_STATUSES)
        .fetch_one(&self.pool)
        .await
    }

    /// Reports the projects of a page that have something to report, several at a time, and moves
    /// the pass past each one once it and every project before it are done. The others are done
    /// from the start. Whether the pass moved past the whole page.
    async fn report_page(
        &self,
        run: &ReportRun<'_>,
        pass: &mut MeteredReportPassState,
        page: &[Uuid],
        saved: &mut Instant,
    ) -> bool {
        let paid_plan_ids = run.usage.payg.paid_plan_ids();
        let to_visit = match self
            .projects_to_visit(page, &paid_plan_ids, run.now())
            .await
        {
            Ok(to_visit) => to_visit,
            Err(err) => {
                tracing::warn!(
                    "{METERED_REPORT_LOCK_KEY}: could not read which projects of the page have something to report, so every one of them is visited: {err}"
                );
                page.iter().copied().collect()
            }
        };
        let mut open = to_visit.clone();
        let mut ahead = page;
        let visits = page.iter().copied().filter(|id| to_visit.contains(id));
        let reports = stream::iter(visits)
            .take_while(|_| std::future::ready(run.may_start_project()))
            .map(|id| async move { (id, self.report_project(run, id).await) })
            .buffer_unordered(run.concurrency());
        let mut reports = std::pin::pin!(reports);
        loop {
            while let Some((project_id, rest)) = ahead.split_first() {
                if open.contains(project_id) {
                    break;
                }
                pass.after_project_id = Some(*project_id);
                pass.projects_reported += u64::from(to_visit.contains(project_id));
                ahead = rest;
            }
            if saved.elapsed() >= run.tuning.save_every {
                save_pass(run.cache, pass).await;
                *saved = Instant::now();
            }
            match reports.next().await {
                Some((project_id, true)) => open.remove(&project_id),
                Some((_, false)) => continue,
                None => return ahead.is_empty(),
            };
        }
    }

    /// Reports every plan of a project, each on its own: one that fails is logged and the next one
    /// reported (`reportMeteredPlansOfProject`). False when the run was made to stop before its
    /// last plan.
    ///
    /// A project that may not incur usage charges has no telemetry to stage or report: what is
    /// unreported of it is waived, once for all of its products. A payment setup that cannot be
    /// read ends the project's report for this pass.
    async fn report_project(&self, run: &ReportRun<'_>, project_id: Uuid) -> bool {
        let mut setup: Option<PaymentSetup> = None;
        let mut is_waived = false;
        let mut is_telemetry_reported = false;
        for plan in PLANS_IN_REPORT_ORDER {
            if run.must_stop() {
                return false;
            }
            let current = match self.payment_setup(run, project_id, setup.take()).await {
                Ok(current) => setup.insert(current),
                Err(err) => {
                    count_billing_metered_report(plan.as_str(), false);
                    log_billing_error(&format!(
                        "{METERED_REPORT_LOCK_KEY}: could not check the payment setup of project {project_id}, so none of its usage is reported until the next pass: {err}"
                    ));
                    return true;
                }
            };
            let live = current.live.as_ref();
            let reported = match (UsageProduct::parse(plan.as_str()), live) {
                (None, live) => {
                    let monitors =
                        self.report_active_monitors(&run.usage, project_id, Some(live), run.now());
                    monitors.await.map(|()| true)
                }
                (Some(_), None) if is_waived => Ok(true),
                (Some(_), None) => {
                    let waived = self
                        .waive_unreported_telemetry_usage(project_id, None, None)
                        .await;
                    is_waived = waived.is_ok();
                    waived.map(|_| true).map_err(billing_err_str)
                }
                (Some(staged_product), Some(live)) => {
                    let report = TelemetryReport {
                        project_id,
                        product: plan,
                        staged_product,
                        live,
                        billing_start: &current.billing_start,
                    };
                    let reported = self.report_telemetry_plan(run, report).await;
                    is_telemetry_reported |= reported.is_ok();
                    reported
                }
            };
            count_billing_metered_report(plan.as_str(), reported.is_ok());
            match reported {
                Ok(true) => {}
                Ok(false) => return false,
                Err(err) => log_billing_error(&format!(
                    "{METERED_REPORT_LOCK_KEY}: error while reporting {} for project {project_id}: {err}",
                    plan.as_str()
                )),
            }
        }
        let is_authorized = setup.is_some_and(|setup| setup.live.is_some());
        // What was told is kept in the cache: with none, nothing is told.
        let alerting = run.mailer.zip(run.cache);
        if let Some((mailer, cache)) = alerting.filter(|_| is_authorized && is_telemetry_reported) {
            let alerted = self
                .send_telemetry_spend_alerts_for_project(
                    project_id,
                    mailer,
                    cache,
                    run.dashboard_url,
                    run.now(),
                )
                .await;
            if let Err(err) = alerted {
                tracing::warn!(
                    "{METERED_REPORT_LOCK_KEY}: failed to evaluate the telemetry spend alerts of project {project_id}: {err}"
                );
            }
        }
        true
    }

    /// The payment setup a project's next plan is reported on: `last`, while it is not a minute
    /// old, or a new read of it (`authorizeMeteredReport`).
    async fn payment_setup(
        &self,
        run: &ReportRun<'_>,
        project_id: Uuid,
        last: Option<PaymentSetup>,
    ) -> Result<PaymentSetup, String> {
        let read_at = run.now();
        let reused_for = ChronoDuration::milliseconds(LIVE_AUTHORIZATION_REUSED_FOR_MS);
        if let Some(last) = last.filter(|last| read_at - last.read_at <= reused_for) {
            return Ok(last);
        }
        let UsageReporting { payg, provider, .. } = run.usage;
        let live = payg
            .authorize_usage_now(project_id, true, Some(provider), read_at)
            .await?;
        let billing_start = match live {
            Some(_) => {
                payg.telemetry_billing_start(project_id, provider, read_at)
                    .await
            }
            None => Ok(None),
        };
        Ok(PaymentSetup {
            read_at,
            live,
            billing_start,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pass day begins at 08:00 UTC, the hour the daily jobs run at: a pass is due once an
    /// earlier day's is done, and not at midnight (#12340).
    #[test]
    fn a_pass_day_begins_at_eight() -> Result<(), chrono::ParseError> {
        for (at, day) in [
            ("2026-03-02T07:59:59Z", "2026-03-01"),
            ("2026-03-02T08:00:00Z", "2026-03-02"),
            ("2026-03-02T23:59:59Z", "2026-03-02"),
            ("2026-03-03T00:00:00Z", "2026-03-02"),
        ] {
            let at: DateTime<Utc> = at.parse()?;
            assert_eq!(pass_day(at).to_string(), day, "{at}");
        }
        Ok(())
    }
}

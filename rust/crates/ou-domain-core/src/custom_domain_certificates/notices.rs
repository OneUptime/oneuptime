//! What a project's owners are told of their custom domains' certificates (#12983), once a day
//! (`Certificates:NotifyCustomDomainOwners`): Node's `CustomDomainCertificateNotices`,
//! `CustomDomainCertificateNotice` and `CertificateOrderFailureCauseUtil.sidesOf`.
//!
//! A custom domain's certificate usually fails for a cause only its project can fix: its DNS
//! record changed or was removed, a CAA record was added, the certificate it uploaded runs
//! out. The daily run finds each domain whose certificate is about to stop working for such a
//! cause:
//!
//! - its free certificate has failed to renew for more than a day, with under three weeks
//!   left ([`NoticeState::RenewalFailing`]);
//! - its CNAME record no longer points here, while its certificate still serves it
//!   ([`NoticeState::CnameRemoved`]), failing as long, so a DNS blip is never told of;
//! - the certificate its owner uploaded expires within 30 days, or within 7.
//!
//! A cause on the server's side (port 80 closed for every domain, Let's Encrypt out of reach,
//! the installation's own rate limit) is never told to a project. Each domain's row keeps what
//! was found (`certificateNotice`), written only on a change and without touching the row's
//! `updatedAt`, which the CNAME sweep reads; the owners hear of each domain once for each
//! change, in one email per project. The rows that count as told are written with what the
//! owners are owed, which a job of its own sends them ([`ou_workers::owed_notices`]).

use super::jobs::NoticeSettings;
use super::orders::{
    failed_at, failures_of, find_certificates_by_domain, CertificateOrderFailureCause,
};
use crate::custom_domains::{normalize_dns_name, CertificateOrderFailure};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_markdown::safe_html_escape;
use ou_workers::catalog::JobDomain;
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::failed;
use ou_workers::owed_notices::{Notice as NoticeToTell, Telling};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Acquire as _, PgExecutor, PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// How long a free certificate's renewal must have failed in a row before its project's owners
/// hear of it (`CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS`).
pub const CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS: i64 = 24;
/// A renewal that fails for another cause of the project's own is told of once fewer days than
/// this are left (`CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT`).
pub const CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT: i64 = 21;
/// An uploaded certificate is told of this many days before it expires
/// (`UPLOADED_CERTIFICATE_WARNING_DAYS`)...
pub const UPLOADED_CERTIFICATE_WARNING_DAYS: i64 = 30;
/// ...and again this many (`UPLOADED_CERTIFICATE_LAST_WARNING_DAYS`).
pub const UPLOADED_CERTIFICATE_LAST_WARNING_DAYS: i64 = 7;

/// What is wrong with a domain's certificate (`CustomDomainCertificateNoticeState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeState {
    /// Its free certificate has failed to renew for a day, with under three weeks left.
    RenewalFailing,
    /// Its CNAME record no longer points here, while its certificate still serves it.
    CnameRemoved,
    /// The certificate its owner uploaded expires within 30 days.
    UploadedExpiresSoon,
    /// The certificate its owner uploaded expires within 7 days.
    UploadedExpiresThisWeek,
}

impl NoticeState {
    const ALL: [Self; 4] = [
        Self::RenewalFailing,
        Self::CnameRemoved,
        Self::UploadedExpiresSoon,
        Self::UploadedExpiresThisWeek,
    ];

    /// The state as a row keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RenewalFailing => "renewal-failing",
            Self::CnameRemoved => "cname-removed",
            Self::UploadedExpiresSoon => "uploaded-expires-soon",
            Self::UploadedExpiresThisWeek => "uploaded-expires-this-week",
        }
    }

    /// A state as a row keeps it, or `None`.
    pub fn read(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == value)
    }

    /// About a certificate its owner uploaded, rather than a free one.
    pub const fn is_uploaded(self) -> bool {
        matches!(
            self,
            Self::UploadedExpiresSoon | Self::UploadedExpiresThisWeek
        )
    }
}

/// Whose move a failed order is (`CertificateOrderFailureSide`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureSide {
    /// The installation's admin fixes it: port 80, the way out, the account.
    Server,
    /// The domain's owner fixes it, or nobody needs to.
    DomainOwner,
}

/// What is wrong with a domain's certificate now (`CustomDomainCertificateProblem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// What.
    pub state: NoticeState,
    /// Why, in English: the Status column's words of the last failed order.
    pub reason: String,
    /// When the domain stops opening over HTTPS, as an ISO date.
    pub stops_working_at: String,
}

/// What a domain's row keeps of it (`certificateNotice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// What.
    pub state: NoticeState,
    /// Why.
    pub reason: String,
    /// When the domain stops opening over HTTPS, as an ISO date.
    pub stops_working_at: String,
    /// When it was first found, as an ISO date.
    pub found_at: String,
    /// When the project's owners were emailed of it; `None` while they were not.
    pub told_at: Option<String>,
}

impl Notice {
    /// The notice as the row keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "state": self.state.as_str(),
            "reason": self.reason,
            "stopsWorkingAt": self.stops_working_at,
            "foundAt": self.found_at,
            "toldAt": self.told_at,
        })
    }
}

/// What the daily run reads of a domain (`CustomDomainCertificateFacts`).
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    /// The domain.
    pub domain: &'a str,
    /// Served with a certificate its owner uploaded.
    pub is_custom_certificate: bool,
    /// When that certificate expires, when known.
    pub uploaded_certificate_expires_at: Option<DateTime<Utc>>,
    /// When its free certificate expires; `None` when it has none.
    pub certificate_expires_at: Option<DateTime<Utc>>,
    /// Its last failed order while none since succeeded.
    pub order_failure: Option<&'a CertificateOrderFailure>,
    /// Whose move that failure is.
    pub order_failure_side: Option<FailureSide>,
}

/// What the run does with a domain's notice (`CustomDomainCertificateNoticeStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// What the row is to keep: `None` for nothing.
    pub notice: Option<Notice>,
    /// Whether its project's owners are to be emailed of it now.
    pub tell: bool,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn date_of(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// "2026-12-24 10:00 UTC": when a domain stops working, in English
/// (`formatCertificateNoticeTime`).
pub fn format_notice_time(value: &str) -> String {
    match date_of(value) {
        Some(at) => at.format("%Y-%m-%d %H:%M UTC").to_string(),
        None => value.to_string(),
    }
}

/// Whose move each failing domain is, by domain (`CertificateOrderFailureCauseUtil.sidesOf`): a
/// cause of the domain's own is its owner's; Let's Encrypt out of reach and the installation's
/// own account are the server's; port 80 is the server's when it fails for HOST, or for two
/// domains or more, and the one domain's otherwise. A failure nobody could read has no side.
pub fn sides_of(
    failing: &[(String, CertificateOrderFailureCause, bool)],
) -> HashMap<String, FailureSide> {
    use CertificateOrderFailureCause as Cause;
    let owners = [
        Cause::Dns,
        Cause::CnameRemoved,
        Cause::Caa,
        Cause::RejectedName,
        Cause::NameRateLimit,
    ];
    let reachability = [
        Cause::Connection,
        Cause::IncorrectResponse,
        Cause::SelfCheck,
    ];
    let reaching: Vec<&(String, Cause, bool)> = failing
        .iter()
        .filter(|(_, cause, _)| reachability.contains(cause))
        .collect();
    let port_80_is_the_servers =
        reaching.len() >= 2 || reaching.iter().any(|(_, _, is_primary)| *is_primary);
    let mut sides = HashMap::new();
    for (domain, cause, _) in failing {
        if owners.contains(cause) {
            sides.insert(domain.clone(), FailureSide::DomainOwner);
        } else if reachability.contains(cause) {
            sides.insert(
                domain.clone(),
                if port_80_is_the_servers {
                    FailureSide::Server
                } else {
                    FailureSide::DomainOwner
                },
            );
        } else if *cause != Cause::Other {
            sides.insert(domain.clone(), FailureSide::Server);
        }
    }
    sides
}

/// What the project's owners are to hear of a domain's certificate now, or `None`: nothing
/// wrong, nothing of theirs, or not for long enough yet (`findProblem`).
pub fn find_problem(facts: &Facts<'_>, now: DateTime<Utc>) -> Option<Problem> {
    if facts.is_custom_certificate {
        return find_uploaded_problem(facts, now);
    }
    let expires_at = facts.certificate_expires_at?;
    let failure = facts.order_failure?;
    // No certificate serves it any more: not "still served".
    if expires_at <= now || facts.order_failure_side != Some(FailureSide::DomainOwner) {
        return None;
    }
    let failing_since = failure
        .first_failed_at
        .as_deref()
        .and_then(date_of)
        .or_else(|| failed_at(failure))?;
    if now - failing_since < ChronoDuration::hours(CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS) {
        return None;
    }
    let cause = failure
        .cause
        .as_deref()
        .and_then(CertificateOrderFailureCause::read);
    if cause == Some(CertificateOrderFailureCause::CnameRemoved) {
        return Some(Problem {
            state: NoticeState::CnameRemoved,
            reason: failure.error.clone(),
            stops_working_at: iso(expires_at),
        });
    }
    if expires_at - now >= ChronoDuration::days(CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT) {
        return None;
    }
    Some(Problem {
        state: NoticeState::RenewalFailing,
        reason: failure.error.clone(),
        stops_working_at: iso(expires_at),
    })
}

fn find_uploaded_problem(facts: &Facts<'_>, now: DateTime<Utc>) -> Option<Problem> {
    let expires_at = facts.uploaded_certificate_expires_at?;
    let left = expires_at - now;
    // `UploadedCertificateStage.stageOf`: expired, this week, soon, or valid.
    let state = if left <= ChronoDuration::zero() {
        return None;
    } else if left <= ChronoDuration::days(UPLOADED_CERTIFICATE_LAST_WARNING_DAYS) {
        NoticeState::UploadedExpiresThisWeek
    } else if left <= ChronoDuration::days(UPLOADED_CERTIFICATE_WARNING_DAYS) {
        NoticeState::UploadedExpiresSoon
    } else {
        return None;
    };
    let stops = iso(expires_at);
    Some(Problem {
        state,
        reason: format!(
            "The certificate uploaded for {} expires on {}. Upload a renewed certificate on its Custom Domains page before then.",
            facts.domain,
            format_notice_time(&stops)
        ),
        stops_working_at: stops,
    })
}

/// What the row is to keep, given the notice it keeps and what is found now, and whether the
/// owners are to be told: once for each state of each certificate, and only while `may_tell`
/// (`next`).
pub fn next(
    kept: Option<&Notice>,
    found: Option<Problem>,
    facts: &Facts<'_>,
    now: DateTime<Utc>,
    may_tell: bool,
) -> Step {
    if let Some(found) = found {
        let notice = match kept {
            Some(kept)
                if kept.state == found.state && kept.stops_working_at == found.stops_working_at =>
            {
                Notice {
                    reason: found.reason,
                    ..kept.clone()
                }
            }
            _ => Notice {
                state: found.state,
                reason: found.reason,
                stops_working_at: found.stops_working_at,
                found_at: iso(now),
                told_at: None,
            },
        };
        let tell = may_tell && notice.told_at.is_none();
        return Step {
            notice: Some(notice),
            tell,
        };
    }
    match kept {
        Some(kept) if is_still_current(kept, facts, now) => Step {
            notice: Some(kept.clone()),
            tell: false,
        },
        _ => Step {
            notice: None,
            tell: false,
        },
    }
}

/// Whether a notice the run did not find again still holds: a free certificate's, while that
/// certificate is still the one the domain has and has not expired, unless the run read a cause
/// on the server's side now (`isStillCurrent`).
pub fn is_still_current(notice: &Notice, facts: &Facts<'_>, now: DateTime<Utc>) -> bool {
    let Some(stops_working_at) = date_of(&notice.stops_working_at) else {
        return false;
    };
    if stops_working_at <= now || notice.state.is_uploaded() || facts.is_custom_certificate {
        return false;
    }
    let Some(expires_at) = facts.certificate_expires_at else {
        return false;
    };
    if expires_at.timestamp_millis() != stops_working_at.timestamp_millis() {
        return false;
    }
    !(facts.order_failure.is_some() && facts.order_failure_side == Some(FailureSide::Server))
}

/// A notice as a row keeps it, or `None` for anything else (`parse`).
pub fn parse_notice(value: &Value) -> Option<Notice> {
    let object = value.as_object()?;
    let state = NoticeState::read(object.get("state")?.as_str()?)?;
    let reason = object.get("reason")?.as_str()?.to_string();
    let stops_working_at = date_of(object.get("stopsWorkingAt")?.as_str()?)?;
    let found_at = date_of(object.get("foundAt")?.as_str()?)?;
    let told_at = object
        .get("toldAt")
        .and_then(Value::as_str)
        .and_then(date_of)
        .map(iso);
    Some(Notice {
        state,
        reason,
        stops_working_at: iso(stops_working_at),
        found_at: iso(found_at),
        told_at,
    })
}

// ============================================================================
// The daily run
// ============================================================================

/// A kind of custom domain, as the run reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    /// A status page's.
    StatusPage,
    /// A dashboard's.
    Dashboard,
    /// A form's.
    Form,
}

impl PageKind {
    const ALL: [Self; 3] = [Self::StatusPage, Self::Dashboard, Self::Form];

    const fn table(self) -> &'static str {
        match self {
            Self::StatusPage => "StatusPageDomain",
            Self::Dashboard => "DashboardDomain",
            Self::Form => "FormDomain",
        }
    }

    const fn pages(self) -> (&'static str, &'static str) {
        match self {
            Self::StatusPage => ("StatusPage", "statusPageId"),
            Self::Dashboard => ("Dashboard", "dashboardId"),
            Self::Form => ("Form", "formId"),
        }
    }

    /// The page a domain serves, as the email names it.
    const fn words(self) -> &'static str {
        match self {
            Self::StatusPage => "status page",
            Self::Dashboard => "dashboard",
            Self::Form => "form",
        }
    }

    /// Its Custom Domains page, under the project's own route in the Dashboard.
    fn custom_domains_path(self, page_id: Uuid) -> String {
        match self {
            Self::StatusPage => format!("status-pages/{page_id}/domains"),
            Self::Dashboard => format!("dashboards/{page_id}/custom-domains"),
            Self::Form => format!("forms/{page_id}/custom-domains"),
        }
    }
}

/// A custom domain as the run reads it (`CustomDomainCertificateNoticeRow`).
#[derive(Debug, Clone)]
pub struct NoticeRow {
    /// Its kind.
    pub kind: PageKind,
    /// `_id`.
    pub id: Uuid,
    /// As the certificate table keeps it.
    pub domain: String,
    /// `projectId`.
    pub project_id: Uuid,
    /// The status page, dashboard or form it serves.
    pub page_id: Uuid,
    /// That page's name.
    pub page_name: String,
    /// `isCustomCertificate`.
    pub is_custom_certificate: bool,
    /// `customCertificateExpiresAt`.
    pub uploaded_certificate_expires_at: Option<DateTime<Utc>>,
    /// What the row keeps.
    pub notice: Option<Notice>,
}

/// What a run did (`CustomDomainCertificateNoticeRunResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoticeRunResult {
    /// Rows whose notice changed.
    pub written: usize,
    /// Domains whose owners are told of them.
    pub told: usize,
    /// Projects whose owners are told, by one email each.
    pub emailed_projects: usize,
}

/// What a run is given.
#[derive(Debug, Clone, Copy)]
pub struct NoticeRun<'a> {
    /// When it runs.
    pub now: DateTime<Utc>,
    /// Whether the owners are emailed (`CUSTOM_DOMAIN_CERTIFICATE_EMAILS`).
    pub may_tell: bool,
    /// HOST's name, whose certificate only the admin can fix.
    pub primary_host: &'a str,
    /// Past it, no other domain is started (#12154).
    pub deadline: Option<&'a JobDeadline>,
}

/// Every status page, dashboard and form domain, or a project's (`readRows`).
async fn read_rows(pool: &PgPool, project_id: Option<Uuid>) -> Result<Vec<NoticeRow>, sqlx::Error> {
    let mut rows = Vec::new();
    for kind in PageKind::ALL {
        let (pages, page_column) = kind.pages();
        let sql = format!(
            r#"SELECT d."_id", d."fullDomain", d."projectId", d."{page_column}" AS "pageId",
                      p."name" AS "pageName", d."isCustomCertificate",
                      d."customCertificateExpiresAt", d."certificateNotice"
               FROM "{}" d
               LEFT JOIN "{pages}" p ON p."_id" = d."{page_column}" AND p."deletedAt" IS NULL
               WHERE d."deletedAt" IS NULL AND ($1::uuid IS NULL OR d."projectId" = $1)
               ORDER BY d."createdAt" DESC"#,
            kind.table()
        );
        for row in sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .fetch_all(pool)
            .await?
        {
            let domain = normalize_dns_name(
                &row.try_get::<Option<String>, _>("fullDomain")?
                    .unwrap_or_default(),
            );
            let page_id: Option<Uuid> = row.try_get("pageId")?;
            let (Some(page_id), false) = (page_id, domain.is_empty()) else {
                continue;
            };
            let notice: Option<Value> = row.try_get("certificateNotice")?;
            rows.push(NoticeRow {
                kind,
                id: row.try_get("_id")?,
                domain,
                project_id: row.try_get("projectId")?,
                page_id,
                page_name: row
                    .try_get::<Option<String>, _>("pageName")?
                    .unwrap_or_default(),
                is_custom_certificate: row.try_get("isCustomCertificate")?,
                uploaded_certificate_expires_at: row.try_get("customCertificateExpiresAt")?,
                notice: notice.as_ref().and_then(parse_notice),
            });
        }
    }
    Ok(rows)
}

/// Keeps `notice` on the domain's row: one statement, no hooks, and the row's `updatedAt` left
/// as it is, which the CNAME sweep reads (`writeNotice`).
async fn write_notice(
    executor: impl PgExecutor<'_>,
    row: &NoticeRow,
    notice: Option<&Notice>,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"UPDATE "{}" SET "certificateNotice" = $1 WHERE "_id" = $2"#,
        row.kind.table()
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(notice.map(Notice::to_json))
        .bind(row.id)
        .execute(executor)
        .await?;
    Ok(())
}

/// The email's subject (`getSubject`): "status.acme.com stops opening over HTTPS on
/// 2026-12-24 10:00 UTC", or "3 custom domains of Acme stop opening over HTTPS soon".
pub fn subject(project_name: Option<&str>, told: &[(NoticeRow, Notice)]) -> String {
    if let [(row, notice)] = told {
        return format!(
            "{} stops opening over HTTPS on {}",
            row.domain,
            format_notice_time(&notice.stops_working_at)
        );
    }
    let name = project_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("your project");
    format!(
        "{} custom domains of {name} stop opening over HTTPS soon",
        told.len()
    )
}

/// Why, in the words the Status column gives (`getWhy`).
pub fn why(notice: &Notice) -> String {
    match notice.state {
        NoticeState::RenewalFailing => format!(
            "Its certificate has failed to renew for more than a day: {}",
            notice.reason
        ),
        _ => notice.reason.clone(),
    }
}

/// A domain's Custom Domains page, or `None` without the Dashboard's address
/// (`getCustomDomainsLink`).
pub fn custom_domains_link(
    dashboard_url: Option<&str>,
    project_id: Uuid,
    kind: PageKind,
    page_id: Uuid,
) -> Option<String> {
    let base = dashboard_url?.trim_end_matches('/');
    Some(format!(
        "{base}/{project_id}/{}",
        kind.custom_domains_path(page_id)
    ))
}

/// The email's body, as the HTML the owners' email places it in (`getHtml`): each domain,
/// soonest to stop working first, with the page it serves, why, when it stops opening over
/// HTTPS, and its Custom Domains page.
pub fn html(dashboard_url: Option<&str>, project_id: Uuid, told: &[(NoticeRow, Notice)]) -> String {
    let mut told: Vec<&(NoticeRow, Notice)> = told.iter().collect();
    told.sort_by(|a, b| {
        a.1.stops_working_at
            .cmp(&b.1.stops_working_at)
            .then_with(|| a.0.domain.cmp(&b.0.domain))
    });
    let mut paragraphs = vec![safe_html_escape(if told.len() == 1 {
        "A custom domain of your project is about to stop opening over HTTPS, for a cause only your project can fix."
    } else {
        "Custom domains of your project are about to stop opening over HTTPS, for causes only your project can fix."
    })];
    for (row, notice) in told {
        let page = if row.page_name.is_empty() {
            row.kind.words().to_string()
        } else {
            format!("{} {}", row.kind.words(), row.page_name)
        };
        let mut lines = vec![
            format!(
                "<b>{}</b> {}",
                safe_html_escape(&row.domain),
                safe_html_escape(&format!("({page})"))
            ),
            safe_html_escape(&why(notice)),
            safe_html_escape(&format!(
                "It stops opening over HTTPS on {}.",
                format_notice_time(&notice.stops_working_at)
            )),
        ];
        match custom_domains_link(dashboard_url, project_id, row.kind, row.page_id) {
            Some(link) => {
                let href = safe_html_escape(&link);
                lines.push(format!(
                    "{} <a href=\"{href}\">{href}</a>",
                    safe_html_escape("Custom Domains:")
                ));
            }
            None => lines.push(safe_html_escape(&format!(
                "Open the Custom Domains page of the {page}."
            ))),
        }
        paragraphs.push(lines.join(" <br/> "));
    }
    paragraphs.push(safe_html_escape(
        "Once the cause is fixed, OneUptime renews free certificates by itself. Project Owners get this email once for each domain and each change, at most once a day; the project's Setup health lists the domains too.",
    ));
    paragraphs.join(" <br/> <br/> ")
}

/// What a project's owners are owed of the domains a run found something new of, until each of
/// them has the email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DomainsNotice {
    project_id: Uuid,
    /// When the run found it: the `told_at` of each of those domains' notices.
    told_at: String,
}

impl DomainsNotice {
    /// The domains whose notice is still the run's, and whose certificate is still the one it
    /// tells of.
    async fn still_to_tell(&self, pool: &PgPool) -> Result<Vec<(NoticeRow, Notice)>, sqlx::Error> {
        let mut told: Vec<(NoticeRow, Notice)> = read_rows(pool, Some(self.project_id))
            .await?
            .into_iter()
            .filter_map(|row| {
                let notice = row.notice.clone()?;
                (notice.told_at.as_ref() == Some(&self.told_at)).then_some((row, notice))
            })
            .collect();
        let names: Vec<String> = told.iter().map(|(row, _)| row.domain.clone()).collect();
        let certificates = find_certificates_by_domain(pool, &names).await?;
        told.retain(|(row, notice)| {
            let ends = if row.is_custom_certificate {
                row.uploaded_certificate_expires_at
            } else {
                certificates.get(&row.domain).map(|cert| cert.expires_at)
            };
            ends.map(iso).as_ref() == Some(&notice.stops_working_at)
        });
        Ok(told)
    }
}

#[async_trait]
impl NoticeToTell for DomainsNotice {
    const JOB: &'static str = "Certificates:TellCustomDomainOwners";
    const DOMAIN: JobDomain = JobDomain::Certificates;

    /// One email to the project's owners, naming every domain that is still about to stop
    /// working (`tellOwners`).
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let settings = NoticeSettings::from_env(&deps.env);
        let told = self.still_to_tell(&deps.pool).await.map_err(failed)?;
        if told.is_empty() || !settings.may_tell {
            return Ok(());
        }
        let project_name: Option<Option<String>> =
            sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
                .bind(self.project_id)
                .fetch_optional(&deps.pool)
                .await
                .map_err(failed)?;
        let subject = subject(project_name.flatten().as_deref(), &told);
        let message = html(settings.dashboard_url.as_deref(), self.project_id, &told);
        telling
            .email_project_owners(self.project_id, &subject, &message)
            .await
    }
}

/// Notes the domains of `found` as told at `told_at`, and with them what the owners of
/// `project_id` are owed. How many it noted.
async fn note_told(
    pool: &PgPool,
    project_id: Uuid,
    told_at: &str,
    found: Vec<(NoticeRow, Notice)>,
) -> Result<usize, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let mut noted = 0;
    for (row, notice) in found {
        let told = Notice {
            told_at: Some(told_at.to_string()),
            ..notice
        };
        // One domain that cannot be written never stops the others.
        let mut savepoint = transaction.begin().await?;
        match write_notice(&mut *savepoint, &row, Some(&told)).await {
            Ok(()) => {
                savepoint.commit().await?;
                noted += 1;
            }
            Err(err) => {
                savepoint.rollback().await?;
                tracing::error!("CustomDomainCertificateNotices: could not keep the certificate notice of {}: {err}", row.domain);
            }
        }
    }
    if noted > 0 {
        let notice = DomainsNotice {
            project_id,
            told_at: told_at.to_string(),
        };
        let name = format!("domains:{project_id}:{told_at}");
        notice.owed(name).write_on(&mut transaction).await?;
        transaction.commit().await?;
    }
    Ok(noted)
}

/// The daily run (`CustomDomainCertificateNotices.run`): reads every custom domain, the free
/// certificate each has, the last failed order of each and of HOST, and whose move each failure
/// is; keeps what it finds on each row; has the owners of each project told that have something
/// new to hear.
///
/// # Errors
///
/// The domains, the certificates or the failures could not be read.
pub async fn run(
    pool: &PgPool,
    cache: &dyn ou_cache::CacheBackend,
    run: NoticeRun<'_>,
) -> Result<NoticeRunResult, String> {
    let rows = read_rows(pool, None).await.map_err(|err| err.to_string())?;
    let primary_host = normalize_dns_name(run.primary_host);
    let mut seen = HashSet::new();
    let names: Vec<String> = rows
        .iter()
        .map(|row| row.domain.clone())
        .chain(std::iter::once(primary_host.clone()))
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect();
    let certificates = find_certificates_by_domain(pool, &names)
        .await
        .map_err(|err| err.to_string())?;
    let failures = failures_of(cache, &names).await;
    let facts_of_failures: Vec<(String, CertificateOrderFailureCause, bool)> = failures
        .iter()
        .filter_map(|(domain, failure)| {
            let cause = failure
                .cause
                .as_deref()
                .and_then(CertificateOrderFailureCause::read)?;
            Some((domain.clone(), cause, *domain == primary_host))
        })
        .collect();
    let sides = sides_of(&facts_of_failures);

    let mut result = NoticeRunResult::default();
    let mut to_tell: BTreeMap<Uuid, Vec<(NoticeRow, Notice)>> = BTreeMap::new();
    for row in rows {
        // Past the deadline no other domain is started; those found are still told of.
        if run.deadline.is_some_and(JobDeadline::has_passed) {
            break;
        }
        let facts = Facts {
            domain: &row.domain,
            is_custom_certificate: row.is_custom_certificate,
            uploaded_certificate_expires_at: row.uploaded_certificate_expires_at,
            certificate_expires_at: certificates.get(&row.domain).map(|cert| cert.expires_at),
            order_failure: failures.get(&row.domain),
            order_failure_side: sides.get(&row.domain).copied(),
        };
        let found = find_problem(&facts, run.now);
        let step = next(row.notice.as_ref(), found, &facts, run.now, run.may_tell);
        match (step.tell, step.notice) {
            (true, Some(notice)) => {
                to_tell
                    .entry(row.project_id)
                    .or_default()
                    .push((row, notice));
            }
            (_, notice) => {
                if row.notice != notice {
                    match write_notice(pool, &row, notice.as_ref()).await {
                        Ok(()) => result.written += 1,
                        // One domain that cannot be written never stops the others.
                        Err(err) => tracing::error!("CustomDomainCertificateNotices: could not keep the certificate notice of {}: {err}", row.domain),
                    }
                }
            }
        }
    }

    let told_at = iso(run.now);
    for (project_id, found) in to_tell {
        match note_told(pool, project_id, &told_at, found).await {
            Ok(0) => {}
            Ok(noted) => {
                result.written += noted;
                result.told += noted;
                result.emailed_projects += 1;
            }
            // Nothing of it is written, so the next run finds it again.
            Err(err) => tracing::error!("CustomDomainCertificateNotices: could not have the owners of project {project_id} told: {err}"),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use CertificateOrderFailureCause as Cause;

    fn at(iso_text: &str) -> DateTime<Utc> {
        date_of(iso_text).unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    fn failure(cause: Option<&str>, first: &str) -> CertificateOrderFailure {
        CertificateOrderFailure {
            error: "CAA says no".to_string(),
            cause: cause.map(ToString::to_string),
            failed_at: "2026-12-16T00:00:00.000Z".to_string(),
            first_failed_at: Some(first.to_string()),
            failures: 4,
        }
    }

    #[test]
    fn port_80_is_one_domains_own_until_two_fail_or_hosts_does() {
        let one = sides_of(&[("a.test".to_string(), Cause::Connection, false)]);
        assert_eq!(one.get("a.test"), Some(&FailureSide::DomainOwner));
        let two = sides_of(&[
            ("a.test".to_string(), Cause::Connection, false),
            ("b.test".to_string(), Cause::IncorrectResponse, false),
            ("c.test".to_string(), Cause::Caa, false),
            ("d.test".to_string(), Cause::Other, false),
            ("e.test".to_string(), Cause::AccountRateLimit, false),
        ]);
        assert_eq!(two.get("a.test"), Some(&FailureSide::Server));
        assert_eq!(two.get("b.test"), Some(&FailureSide::Server));
        assert_eq!(two.get("c.test"), Some(&FailureSide::DomainOwner));
        assert_eq!(two.get("d.test"), None);
        assert_eq!(two.get("e.test"), Some(&FailureSide::Server));
        let host = sides_of(&[
            ("a.test".to_string(), Cause::Connection, false),
            ("host.test".to_string(), Cause::SelfCheck, true),
        ]);
        assert_eq!(host.get("a.test"), Some(&FailureSide::Server));
    }

    #[test]
    fn a_renewal_failing_for_a_day_with_three_weeks_left_is_found_and_told_once(
    ) -> Result<(), String> {
        let now = at("2026-12-16T12:00:00.000Z");
        let failing = failure(Some("caa"), "2026-12-15T10:00:00.000Z");
        let facts = Facts {
            domain: "status.acme.test",
            is_custom_certificate: false,
            uploaded_certificate_expires_at: None,
            certificate_expires_at: Some(at("2026-12-30T00:00:00.000Z")),
            order_failure: Some(&failing),
            order_failure_side: Some(FailureSide::DomainOwner),
        };
        let step = next(None, find_problem(&facts, now), &facts, now, true);
        assert!(step.tell);
        let notice = step.notice.ok_or("no notice")?;
        assert_eq!(notice.state, NoticeState::RenewalFailing);
        assert_eq!(notice.reason, "CAA says no");
        assert_eq!(notice.stops_working_at, "2026-12-30T00:00:00.000Z");
        // Told: the next run keeps it, and tells nobody again.
        let told = Notice {
            told_at: Some(iso(now)),
            ..notice
        };
        let again = next(Some(&told), find_problem(&facts, now), &facts, now, true);
        assert!(!again.tell);
        assert_eq!(again.notice, Some(told.clone()));
        // The emails off: kept, never told.
        let quiet = next(None, find_problem(&facts, now), &facts, now, false);
        assert!(!quiet.tell && quiet.notice.is_some());
        // Under a day of failing: nothing yet.
        let new_failure = failure(Some("caa"), "2026-12-16T00:00:00.000Z");
        let young = Facts {
            order_failure: Some(&new_failure),
            ..facts
        };
        assert_eq!(find_problem(&young, now), None);
        // A server's cause: never a project's.
        let server = Facts {
            order_failure_side: Some(FailureSide::Server),
            ..facts
        };
        assert_eq!(find_problem(&server, now), None);
        // Over three weeks left: not yet, unless the record is gone.
        let later = Facts {
            certificate_expires_at: Some(at("2027-02-01T00:00:00.000Z")),
            ..facts
        };
        assert_eq!(find_problem(&later, now), None);
        let removed = failure(Some("cname-removed"), "2026-12-14T00:00:00.000Z");
        let gone = Facts {
            order_failure: Some(&removed),
            ..later
        };
        assert_eq!(
            find_problem(&gone, now).map(|problem| problem.state),
            Some(NoticeState::CnameRemoved)
        );
        Ok(())
    }

    #[test]
    fn an_uploaded_certificate_is_told_of_a_month_and_a_week_ahead() {
        let now = at("2026-12-16T12:00:00.000Z");
        let uploaded = |expires: &str| Facts {
            domain: "own.acme.test",
            is_custom_certificate: true,
            uploaded_certificate_expires_at: Some(at(expires)),
            certificate_expires_at: None,
            order_failure: None,
            order_failure_side: None,
        };
        assert_eq!(
            find_problem(&uploaded("2027-02-01T00:00:00.000Z"), now),
            None
        );
        let soon = find_problem(&uploaded("2027-01-10T00:00:00.000Z"), now);
        assert_eq!(
            soon.as_ref().map(|p| p.state),
            Some(NoticeState::UploadedExpiresSoon)
        );
        assert_eq!(
            soon.map(|p| p.reason),
            Some("The certificate uploaded for own.acme.test expires on 2027-01-10 00:00 UTC. Upload a renewed certificate on its Custom Domains page before then.".to_string())
        );
        assert_eq!(
            find_problem(&uploaded("2026-12-20T00:00:00.000Z"), now).map(|p| p.state),
            Some(NoticeState::UploadedExpiresThisWeek)
        );
        assert_eq!(
            find_problem(&uploaded("2026-12-01T00:00:00.000Z"), now),
            None
        );
    }

    #[test]
    fn a_kept_notice_lasts_while_its_certificate_is_the_one_served() {
        let now = at("2026-12-16T12:00:00.000Z");
        let kept = Notice {
            state: NoticeState::RenewalFailing,
            reason: "x".to_string(),
            stops_working_at: "2026-12-30T00:00:00.000Z".to_string(),
            found_at: "2026-12-15T00:00:00.000Z".to_string(),
            told_at: Some("2026-12-15T00:00:00.000Z".to_string()),
        };
        let facts = Facts {
            domain: "status.acme.test",
            is_custom_certificate: false,
            uploaded_certificate_expires_at: None,
            certificate_expires_at: Some(at("2026-12-30T00:00:00.000Z")),
            order_failure: None,
            order_failure_side: None,
        };
        // Its failure record lost with Valkey: kept, told already.
        assert_eq!(
            next(Some(&kept), None, &facts, now, true).notice,
            Some(kept.clone())
        );
        // Renewed: a new certificate, the notice is gone.
        let renewed = Facts {
            certificate_expires_at: Some(at("2027-03-01T00:00:00.000Z")),
            ..facts
        };
        assert_eq!(next(Some(&kept), None, &renewed, now, true).notice, None);
        // Round trip through the row.
        assert_eq!(parse_notice(&kept.to_json()), Some(kept));
        assert_eq!(parse_notice(&json!({ "state": "nope" })), None);
    }

    #[test]
    fn the_email_names_each_domain_its_page_and_its_custom_domains_page() {
        let project = Uuid::nil();
        let row = NoticeRow {
            kind: PageKind::Dashboard,
            id: Uuid::nil(),
            domain: "board.acme.test".to_string(),
            project_id: project,
            page_id: Uuid::nil(),
            page_name: "Ops <Board>".to_string(),
            is_custom_certificate: false,
            uploaded_certificate_expires_at: None,
            notice: None,
        };
        let notice = Notice {
            state: NoticeState::CnameRemoved,
            reason: "Its CNAME record was removed.".to_string(),
            stops_working_at: "2026-12-24T10:00:00.000Z".to_string(),
            found_at: "2026-12-16T00:00:00.000Z".to_string(),
            told_at: None,
        };
        let told = vec![(row, notice)];
        assert_eq!(
            subject(Some("Acme"), &told),
            "board.acme.test stops opening over HTTPS on 2026-12-24 10:00 UTC"
        );
        let body = html(
            Some("https://oneuptime.acme.test/dashboard"),
            project,
            &told,
        );
        assert!(
            body.contains("<b>board.acme.test</b> (dashboard Ops &lt;Board&gt;)"),
            "{body}"
        );
        assert!(body.contains(&format!(
            "https://oneuptime.acme.test/dashboard/{project}/dashboards/{}/custom-domains",
            Uuid::nil()
        )));
        assert!(html(None, project, &told)
            .contains("Open the Custom Domains page of the dashboard Ops &lt;Board&gt;."));
    }
}

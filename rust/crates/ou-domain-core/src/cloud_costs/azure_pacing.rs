//! Azure Cost Management, asked at the pace a tenant allows (Node's `AzureCostManagement` and
//! `AzureRateLimit`, #10295).
//!
//! Cost Management's Query API limits a tenant by the query processing units (QPU) its
//! queries cost, one for each month of data a query reads: 12 in 10 seconds, 60 in a minute
//! and 600 in an hour. Beside them are limits on the requests of one scope (entity), of the
//! tenant and of the client type, each with a retry-after header of its own. Every caller of
//! the tenant shares them. So, per tenant:
//!
//! - one query at a time, sent once it fits in two thirds of every QPU quota (the third left
//!   to the tenant's other callers), charged a QPU for each calendar month its days touch,
//!   then what Azure says it consumed. Each page of an answer is a query of its own;
//! - a throttled answer (429, or a 502, 503 or 504 that will pass) holds the tenant - or only
//!   its scope, when the scope's limit alone asked - for the longest wait its headers name,
//!   else a backoff doubling from five seconds, with up to a second of jitter;
//! - a wait that would end after the read's time is up is not waited: the query is put off
//!   to that time ([`Throttled`]), and the read carries on from there at the first read
//!   after it.
//!
//! The pacer is the tenant's, kept between reads in this process, since the hour's quota spans
//! reads.

use super::records::{ReadBudget, ReadError};
use crate::cloud_savings::cloud::{format_http_error, plain_http_error_detail, scrub, CloudError};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, NaiveDate, Utc};
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::HeaderMap;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The Query API's QPU quotas, each a tenant's: (span in milliseconds, QPU).
pub const QPU_QUOTAS: [(i64, f64); 3] = [(10_000, 12.0), (60_000, 60.0), (3_600_000, 600.0)];
/// The share of each quota OneUptime's queries take: the rest is the tenant's other callers'.
pub const QPU_SHARE: f64 = 2.0 / 3.0;
/// A request quota said spent ("DefaultQuota:0"): none of its requests until this long after.
pub const SPENT_REQUESTS_HOLD_MS: i64 = 60_000;
/// A QPU quota said spent: held for the shortest QPU window.
pub const SPENT_QPU_HOLD_MS: i64 = 10_000;
/// How many times one page is asked while it is throttled, each after its wait.
pub const PAGE_TRIES: u32 = 3;
/// The wait when a throttle names none, doubled at each try after it.
pub const FIRST_BACKOFF_MS: i64 = 5_000;
/// At most this much more than a throttle asked for, at random.
pub const MAX_JITTER_MS: i64 = 1_000;
/// How long the pacer remembers what was asked: the longest quota's span.
const MEMORY_MS: i64 = 3_600_000;
/// The most a wait an answer asks for is held to: longer is the caller's to put off.
pub const RATE_LIMIT_MAX_WAIT_MS: i64 = 3_600_000;
/// The least a wait that is read waits (`DEFAULT_RETRY_AFTER_MIN_MS`).
const RETRY_AFTER_MIN_MS: i64 = 1_000;
/// The client type every Cost Management request names (`AZURE_COST_CLIENT_TYPE`).
pub const COST_CLIENT_TYPE: &str = "OneUptime";

const QPU_CONSUMED_HEADER: &str = "x-ms-ratelimit-microsoft.costmanagement-qpu-consumed";
const QPU_REMAINING_HEADER: &str = "x-ms-ratelimit-microsoft.costmanagement-qpu-remaining";
const ENTITY_REQUESTS_HEADER: &str =
    "x-ms-ratelimit-remaining-microsoft.costmanagement-entity-requests";
const TENANT_REQUESTS_HEADER: &str =
    "x-ms-ratelimit-remaining-microsoft.costmanagement-tenant-requests";
const CLIENT_TYPE_REQUESTS_HEADER: &str =
    "x-ms-ratelimit-remaining-microsoft.costmanagement-clienttype-requests";

/// What an Azure answer's headers say of its rate limits (`AzureRateLimit`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RateLimit {
    /// The longest wait any header asked for, in milliseconds.
    pub retry_after_ms: Option<i64>,
    /// That wait was asked by the scope's own limit alone (entity), not the tenant's.
    pub is_scope_only: bool,
    /// The query processing units the query cost.
    pub qpu_consumed: Option<f64>,
    /// The least any of the tenant's QPU quotas has left.
    pub qpu_remaining: Option<f64>,
    /// Requests left of the scope.
    pub entity_requests_remaining: Option<f64>,
    /// Requests left of the tenant.
    pub tenant_requests_remaining: Option<f64>,
    /// Requests left of the client type.
    pub client_type_requests_remaining: Option<f64>,
}

/// `readAzureQuotaNumber`: the least number a quota header lists - "DefaultQuota:15" is 15,
/// "QueryQuota10s:10,QueryQuota1hr:598" is 10, "3" is 3; `None` for one with no number.
pub fn quota_number(value: &str) -> Option<f64> {
    value
        .split([',', ';'])
        .filter_map(|part| {
            let text = match (part.rfind(':'), part.rfind('=')) {
                (Some(at), _) => &part[at + 1..],
                (None, Some(at)) => &part[at + 1..],
                (None, None) => part,
            };
            let text = text.trim();
            let shaped = !text.is_empty()
                && text.split_once('.').map_or_else(
                    || text.bytes().all(|b| b.is_ascii_digit()),
                    |(whole, fraction)| {
                        !whole.is_empty()
                            && !fraction.is_empty()
                            && whole.bytes().all(|b| b.is_ascii_digit())
                            && fraction.bytes().all(|b| b.is_ascii_digit())
                    },
                );
            if shaped {
                text.parse::<f64>().ok()
            } else {
                None
            }
        })
        .reduce(f64::min)
}

/// The wait one header asks for, in milliseconds (`readWaitMs`): `Retry-After` as RFC 9110
/// writes it, an `x-ms-ratelimit` one in seconds. "0" asks for none; anything else that is not
/// a number is nothing said.
fn wait_ms(name: &str, value: &str, now_ms: i64) -> Option<i64> {
    let text = value.trim();
    if !text.is_empty() && text.bytes().all(|b| b == b'0') {
        return Some(0);
    }
    let wait = if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        text.parse::<i64>()
            .map_or(i64::MAX, |seconds| seconds.saturating_mul(1_000))
    } else if name == "retry-after" {
        DateTime::parse_from_rfc2822(text)
            .ok()
            .map(|at| at.timestamp_millis() - now_ms)?
    } else {
        return None;
    };
    Some(wait.clamp(RETRY_AFTER_MIN_MS, RATE_LIMIT_MAX_WAIT_MS))
}

/// `readAzureRateLimit`: what an answer's headers say. Nothing here fails.
pub fn read_rate_limit(headers: &HeaderMap, now_ms: i64) -> RateLimit {
    let mut rate_limit = RateLimit::default();
    let mut tenant_wait: Option<i64> = None;
    let mut scope_wait: Option<i64> = None;
    for (name, value) in headers {
        let name = name.as_str().to_lowercase();
        let named_wait = name == "retry-after"
            || (name.starts_with("x-ms-ratelimit-") && name.ends_with("retry-after"));
        if !named_wait {
            continue;
        }
        let Some(wait) = value.to_str().ok().and_then(|v| wait_ms(&name, v, now_ms)) else {
            continue;
        };
        if name.ends_with("-entity-retry-after") {
            scope_wait = Some(scope_wait.unwrap_or(0).max(wait));
        } else {
            tenant_wait = Some(tenant_wait.unwrap_or(0).max(wait));
        }
    }
    let longest = tenant_wait.unwrap_or(0).max(scope_wait.unwrap_or(0));
    if longest > 0 {
        rate_limit.retry_after_ms = Some(longest);
        rate_limit.is_scope_only = tenant_wait.unwrap_or(0) == 0;
    }
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(quota_number)
    };
    rate_limit.qpu_consumed = header(QPU_CONSUMED_HEADER);
    rate_limit.qpu_remaining = header(QPU_REMAINING_HEADER);
    rate_limit.entity_requests_remaining = header(ENTITY_REQUESTS_HEADER);
    rate_limit.tenant_requests_remaining = header(TENANT_REQUESTS_HEADER);
    rate_limit.client_type_requests_remaining = header(CLIENT_TYPE_REQUESTS_HEADER);
    rate_limit
}

/// `getAzureCostQueryQpu`: the QPU a query may cost - one for each calendar month its days
/// touch, at least one. September 1 to November 20 is three; a week across a month's end two.
pub fn query_qpu(from: NaiveDate, to: NaiveDate) -> f64 {
    use chrono::Datelike;
    if to < from {
        return 1.0;
    }
    let months = (to.year() - from.year()) * 12 + to.month() as i32 - from.month() as i32 + 1;
    f64::from(months.max(1))
}

/// A query Cost Management's limits put off: it may be asked from `retry_at_ms` - after the
/// read's time is up, or its tries ran out (`AzureCostThrottled`).
#[derive(Debug, Clone, PartialEq)]
pub struct Throttled {
    /// When it may be asked, in milliseconds since the epoch.
    pub retry_at_ms: i64,
}

/// Why a page of a query was not answered.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryError {
    /// The read's own request budget was spent (`CloudReadBudgetSpent`).
    BudgetSpent,
    /// Cost Management's limits put it off.
    Throttled(Throttled),
    /// Cost Management refused or failed.
    Cloud(CloudError),
}

impl From<ReadError> for QueryError {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::BudgetSpent => Self::BudgetSpent,
            ReadError::Cloud(error) => Self::Cloud(error),
        }
    }
}

/// One query's charge against the quotas, settled once Azure says what it cost.
#[derive(Debug, Clone)]
struct Charge {
    id: u64,
    at_ms: i64,
    qpu: f64,
}

/// A tenant's Cost Management quotas as OneUptime has used them (`AzureCostPacer`): what it
/// asked in the last hour, and until when a throttle holds the tenant or a scope of it.
#[derive(Debug, Default)]
pub struct Pacer {
    charges: Vec<Charge>,
    next_id: u64,
    tenant_held_until_ms: i64,
    scopes_held_until_ms: HashMap<String, i64>,
}

impl Pacer {
    /// `whenFits`: the earliest time from `now_ms` a query of `qpu` on `scope` may be sent -
    /// once no throttle holds it, and every quota's window has room for it within OneUptime's
    /// share. A query larger than a share goes when its window is empty.
    pub fn when_fits(&mut self, now_ms: i64, qpu: f64, scope: &str) -> i64 {
        self.forget(now_ms);
        let mut at_ms = now_ms
            .max(self.tenant_held_until_ms)
            .max(self.scopes_held_until_ms.get(scope).copied().unwrap_or(0));
        for (span_ms, limit) in QPU_QUOTAS {
            let cap = (limit * QPU_SHARE).floor().max(qpu);
            let window_start = at_ms - span_ms;
            let mut in_window: Vec<&Charge> = self
                .charges
                .iter()
                .filter(|charge| charge.at_ms > window_start)
                .collect();
            in_window.sort_by_key(|charge| charge.at_ms);
            let mut used: f64 = in_window.iter().map(|charge| charge.qpu).sum();
            // Wait for the oldest charges to leave the window until the query fits.
            for charge in in_window {
                if used + qpu <= cap {
                    break;
                }
                used -= charge.qpu;
                at_ms = at_ms.max(charge.at_ms + span_ms);
            }
        }
        at_ms
    }

    /// A query sent at `at_ms`, charged what it may cost.
    fn charge(&mut self, at_ms: i64, qpu: f64) -> u64 {
        self.next_id += 1;
        self.charges.push(Charge {
            id: self.next_id,
            at_ms,
            qpu: qpu.max(0.0),
        });
        self.next_id
    }

    /// What a query cost, as Azure said it: nothing, for one refused before it ran.
    fn settle(&mut self, id: u64, qpu: f64) {
        if qpu.is_finite() && qpu >= 0.0 {
            if let Some(charge) = self.charges.iter_mut().find(|charge| charge.id == id) {
                charge.qpu = qpu;
            }
        }
    }

    /// Holds the tenant until `until_ms`.
    pub fn hold_tenant(&mut self, until_ms: i64) {
        self.tenant_held_until_ms = self.tenant_held_until_ms.max(until_ms);
    }

    /// Holds one scope of the tenant until `until_ms`.
    pub fn hold_scope(&mut self, scope: &str, until_ms: i64) {
        let held = self
            .scopes_held_until_ms
            .entry(scope.to_string())
            .or_insert(0);
        *held = (*held).max(until_ms);
    }

    /// What happened more than an hour ago no quota holds any more.
    fn forget(&mut self, now_ms: i64) {
        self.charges
            .retain(|charge| charge.at_ms > now_ms - MEMORY_MS);
        self.scopes_held_until_ms
            .retain(|_, until_ms| *until_ms > now_ms);
    }
}

/// Each tenant's pacer, by its rate-limit key: shared by its connections, one query at a time.
fn pacers() -> &'static parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<Pacer>>>> {
    static PACERS: OnceLock<parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<Pacer>>>>> =
        OnceLock::new();
    PACERS.get_or_init(Default::default)
}

/// `getAzureCostPacer`: the tenant's pacer (`cloud|tenant`, lower case).
pub fn pacer_of(key: &str) -> Arc<tokio::sync::Mutex<Pacer>> {
    let mut pacers = pacers().lock();
    Arc::clone(pacers.entry(key.to_string()).or_default())
}

/// `forgetAzureCostPacers`: every tenant as if it had asked nothing - what a test does when
/// the time its holds span has passed.
#[cfg(any(test, feature = "testkit"))]
pub fn forget_pacers() {
    pacers().lock().clear();
}

/// The time a read of costs goes by (`AzureCostClock`): the clock, moved on by the read's own
/// waits, and never read going back.
#[derive(Debug)]
struct Clock {
    floor_ms: parking_lot::Mutex<i64>,
}

impl Clock {
    fn new() -> Self {
        Self {
            floor_ms: parking_lot::Mutex::new(Utc::now().timestamp_millis()),
        }
    }

    fn now_ms(&self) -> i64 {
        let mut floor = self.floor_ms.lock();
        *floor = (*floor).max(Utc::now().timestamp_millis());
        *floor
    }

    async fn sleep(&self, milliseconds: i64) {
        if milliseconds <= 0 {
            return;
        }
        let until = self.now_ms() + milliseconds;
        tokio::time::sleep(Duration::from_millis(milliseconds.unsigned_abs()))
            .outside()
            .await;
        let mut floor = self.floor_ms.lock();
        *floor = (*floor).max(until);
    }
}

/// How a read reaches Cost Management: its token, its host and its tenant's key.
#[derive(Debug, Clone)]
pub struct Management {
    /// Resource Manager's base, `https://management.azure.com` (or a test's).
    pub base: String,
    /// The app's token.
    pub token: String,
    /// The app's secret, kept out of what is said.
    pub secret: String,
    /// The tenant's rate-limit key (`getRateLimitKey`).
    pub tenant_key: String,
}

impl Management {
    /// `isManagementUrl`: a next page on the management host, where the token may go.
    fn is_management_url(&self, url: &str) -> bool {
        match (url::Url::parse(url), url::Url::parse(&self.base)) {
            (Ok(url), Ok(base)) => {
                url.host_str() == base.host_str()
                    && url.port_or_known_default() == base.port_or_known_default()
            }
            _ => false,
        }
    }
}

/// The queries of one read of costs, each paced against its tenant's quotas and held to the
/// read's time (`AzureCostReader`).
#[derive(Debug)]
pub struct CostReader<'a> {
    clouds: &'a Clouds,
    management: Management,
    budget: &'a ReadBudget,
    clock: Clock,
    pacer: Arc<tokio::sync::Mutex<Pacer>>,
    deadline_ms: i64,
    /// Pages Cost Management answered this read, every query's.
    answered_pages: parking_lot::Mutex<usize>,
}

/// One page's answer: its properties.
type Page = Map<String, Value>;

impl<'a> CostReader<'a> {
    /// The reader of one read: its tenant's pacer, its time the read's budget's.
    pub fn new(clouds: &'a Clouds, management: Management, budget: &'a ReadBudget) -> Self {
        let clock = Clock::new();
        let deadline_ms =
            clock.now_ms() + i64::try_from(budget.remaining().as_millis()).unwrap_or(i64::MAX / 2);
        let pacer = pacer_of(&management.tenant_key);
        Self {
            clouds,
            management,
            budget,
            clock,
            pacer,
            deadline_ms,
            answered_pages: parking_lot::Mutex::new(0),
        }
    }

    /// When the read's time is up, on its clock.
    pub fn deadline_ms(&self) -> i64 {
        self.deadline_ms
    }

    /// The time now, on the read's clock.
    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// The pages Cost Management has answered this read.
    pub fn answered_pages(&self) -> usize {
        *self.answered_pages.lock()
    }

    /// `whenFits`: the earliest time queries of `qpu` in all, on `scope`, fit the tenant's
    /// quotas at once.
    pub async fn when_fits(&self, qpu: f64, scope: &str) -> i64 {
        let now = self.clock.now_ms();
        self.pacer.lock().await.when_fits(now, qpu, scope)
    }

    /// `query`: every page of one query over a scope ("/subscriptions/<id>"), each handed to
    /// `on_page` as Cost Management answers it, to the last page or `max_pages` - `false` when
    /// `max_pages` stopped it, or a next page was on another host. A next page is followed only
    /// on the management host, where the token may go.
    #[allow(clippy::too_many_arguments)]
    pub async fn query(
        &self,
        scope: &str,
        api_version: &str,
        body: &Value,
        qpu: f64,
        step: &str,
        max_pages: usize,
        on_page: &mut (dyn FnMut(&Page) + Send),
    ) -> Result<bool, QueryError> {
        let mut url = format!(
            "{}{scope}/providers/Microsoft.CostManagement/query?api-version={api_version}",
            self.management.base
        );
        for _ in 0..max_pages {
            let answer = self.ask(&url, body, step, scope, qpu).await?;
            let properties = answer
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            *self.answered_pages.lock() += 1;
            on_page(&properties);
            let next = properties
                .get("nextLink")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if next.is_empty() || next == url {
                return Ok(true);
            }
            if !self.management.is_management_url(&next) {
                return Ok(false);
            }
            url = next;
        }
        Ok(false)
    }

    /// One page, asked when the tenant has room, and again after a throttle's wait while the
    /// read has time and tries left.
    async fn ask(
        &self,
        url: &str,
        body: &Value,
        step: &str,
        scope: &str,
        qpu: f64,
    ) -> Result<Map<String, Value>, QueryError> {
        let mut tries = 0u32;
        loop {
            tries += 1;
            // One query of the tenant at a time: the turn is held until the answer.
            let mut pacer = self.pacer.lock().await;
            let at_ms = pacer.when_fits(self.clock.now_ms(), qpu, scope);
            if at_ms > self.deadline_ms {
                return Err(QueryError::Throttled(Throttled { retry_at_ms: at_ms }));
            }
            let turn = self.clock.sleep(at_ms - self.clock.now_ms());
            self.budget.or_end(turn).await;
            let charge = pacer.charge(self.clock.now_ms(), qpu);
            if self.budget.spend().is_err() {
                pacer.settle(charge, 0.0);
                return Err(QueryError::BudgetSpent);
            }
            let sent = self
                .clouds
                .http
                .post(url)
                .bearer_auth(&self.management.token)
                .header(reqwest::header::ACCEPT, "application/json")
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .header("ClientType", COST_CLIENT_TYPE)
                .body(body.to_string())
                .send()
                .outside()
                .await;
            let response = match sent {
                Ok(response) => response,
                Err(error) => {
                    pacer.settle(charge, 0.0);
                    return Err(QueryError::Cloud(CloudError::unreachable(
                        "Azure", step, &error,
                    )));
                }
            };
            let status = response.status().as_u16();
            let rate_limit = read_rate_limit(response.headers(), self.clock.now_ms());
            let text = response.text().outside().await.unwrap_or_default();
            let secrets = [
                self.management.secret.as_str(),
                self.management.token.as_str(),
            ];
            if (200..300).contains(&status) {
                self.learn(&mut pacer, &rate_limit, charge, scope);
                if status == 204 {
                    // "The resource is not available": no costs to give.
                    return Ok(Map::new());
                }
                return match serde_json::from_str::<Value>(&text) {
                    Ok(Value::Object(answer)) => Ok(answer),
                    _ => Err(QueryError::Cloud(CloudError::from_status(
                        format!(
                            "Azure {step} returned a response that is not a JSON object (HTTP {status})."
                        ),
                        status,
                        String::new(),
                    ))),
                };
            }
            if !matches!(status, 429 | 502 | 503 | 504) {
                if matches!(status, 400 | 401 | 403 | 404) {
                    // Refused before it ran: it cost no QPU.
                    pacer.settle(charge, 0.0);
                }
                return Err(QueryError::Cloud(azure_error(
                    step, status, &text, &secrets,
                )));
            }
            self.learn(&mut pacer, &rate_limit, charge, scope);
            let wait = rate_limit
                .retry_after_ms
                .unwrap_or_else(|| FIRST_BACKOFF_MS * 2_i64.pow(tries.saturating_sub(1).min(20)));
            let until = self.clock.now_ms() + wait + jitter_ms(wait);
            if rate_limit.is_scope_only {
                pacer.hold_scope(scope, until);
            } else {
                pacer.hold_tenant(until);
            }
            drop(pacer);
            if tries >= PAGE_TRIES || until > self.deadline_ms {
                return Err(QueryError::Throttled(Throttled { retry_at_ms: until }));
            }
        }
    }

    /// `learn`: what an answer's headers said - what the query cost, and a quota said spent,
    /// which holds what it limits so the next request is not refused.
    fn learn(&self, pacer: &mut Pacer, rate_limit: &RateLimit, charge: u64, scope: &str) {
        if let Some(consumed) = rate_limit.qpu_consumed {
            pacer.settle(charge, consumed);
        }
        let now = self.clock.now_ms();
        if rate_limit.tenant_requests_remaining == Some(0.0)
            || rate_limit.client_type_requests_remaining == Some(0.0)
        {
            pacer.hold_tenant(now + SPENT_REQUESTS_HOLD_MS);
        }
        if rate_limit.entity_requests_remaining == Some(0.0) {
            pacer.hold_scope(scope, now + SPENT_REQUESTS_HOLD_MS);
        }
        if rate_limit.qpu_remaining == Some(0.0) {
            pacer.hold_tenant(now + SPENT_QPU_HOLD_MS);
        }
    }
}

/// A tenth of the wait, a second at most, at random (`getJitterMs`).
fn jitter_ms(wait_ms: i64) -> i64 {
    let fraction = f64::from(rand::random::<u16>()) / f64::from(u16::MAX);
    let most = (wait_ms as f64 / 10.0).min(MAX_JITTER_MS as f64);
    (most * fraction).round() as i64
}

/// Azure's own reason in an error answer: `error.message`, else plain non-markup text.
fn azure_reason(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|parsed| {
            parsed
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map(|m| m.trim().to_string())
        })
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| plain_http_error_detail(body))
}

/// A Cost Management answer outside 2xx, as the person reads it: its status sorts it.
fn azure_error(step: &str, status: u16, body: &str, secrets: &[&str]) -> CloudError {
    let reason = azure_reason(body);
    CloudError::from_status(
        scrub(&format_http_error("Azure", step, status, &reason), secrets),
        status,
        scrub(body, secrets),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use axum::extract::Query;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use reqwest::header::{HeaderName, HeaderValue};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                map.insert(name, value);
            }
        }
        map
    }

    #[test]
    fn a_quota_header_reads_as_its_least_number() {
        assert_eq!(quota_number("DefaultQuota:15"), Some(15.0));
        assert_eq!(
            quota_number("QueryQuota10s:10,QueryQuota1hr:598"),
            Some(10.0)
        );
        assert_eq!(quota_number("3"), Some(3.0));
        assert_eq!(quota_number("2.5"), Some(2.5));
        assert_eq!(quota_number("none"), None);
        assert_eq!(quota_number(""), None);
    }

    #[test]
    fn the_longest_wait_any_header_names_is_the_wait_and_a_scope_alone_holds_its_scope() {
        let now = 1_000_000;
        let tenant = read_rate_limit(
            &headers(&[
                ("retry-after", "2"),
                (
                    "x-ms-ratelimit-microsoft.costmanagement-qpu-retry-after",
                    "30",
                ),
                ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "3"),
                (
                    "x-ms-ratelimit-microsoft.costmanagement-qpu-remaining",
                    "QueryQuota10s:0,QueryQuota1hr:500",
                ),
            ]),
            now,
        );
        assert_eq!(tenant.retry_after_ms, Some(30_000));
        assert!(!tenant.is_scope_only);
        assert_eq!(tenant.qpu_consumed, Some(3.0));
        assert_eq!(tenant.qpu_remaining, Some(0.0));
        let scope = read_rate_limit(
            &headers(&[(
                "x-ms-ratelimit-microsoft.costmanagement-entity-retry-after",
                "12",
            )]),
            now,
        );
        assert_eq!(scope.retry_after_ms, Some(12_000));
        assert!(scope.is_scope_only);
        let none = read_rate_limit(
            &headers(&[(
                "x-ms-ratelimit-microsoft.costmanagement-qpu-retry-after",
                "0",
            )]),
            now,
        );
        assert_eq!(none.retry_after_ms, None);
        let capped = read_rate_limit(&headers(&[("retry-after", "999999")]), now);
        assert_eq!(capped.retry_after_ms, Some(RATE_LIMIT_MAX_WAIT_MS));
    }

    #[test]
    fn a_query_costs_a_qpu_for_each_month_its_days_touch() {
        let day = |y: i32, m: u32, d: u32| NaiveDate::from_ymd_opt(y, m, d).unwrap_or_default();
        assert_eq!(query_qpu(day(2026, 9, 1), day(2026, 11, 20)), 3.0);
        assert_eq!(query_qpu(day(2026, 11, 28), day(2026, 12, 3)), 2.0);
        assert_eq!(query_qpu(day(2026, 12, 1), day(2026, 12, 16)), 1.0);
        assert_eq!(query_qpu(day(2026, 12, 16), day(2026, 12, 1)), 1.0);
    }

    #[test]
    fn a_query_waits_until_it_fits_two_thirds_of_every_quota() {
        let mut pacer = Pacer::default();
        let now = 10_000_000;
        // Eight QPU fit the ten seconds' share (12 x 2/3).
        for _ in 0..8 {
            let at = pacer.when_fits(now, 1.0, "/subscriptions/a");
            assert_eq!(at, now);
            pacer.charge(at, 1.0);
        }
        // The ninth waits for the first to leave the window.
        assert_eq!(pacer.when_fits(now, 1.0, "/subscriptions/a"), now + 10_000);
        // A held scope waits; another scope of the tenant does not.
        let mut held = Pacer::default();
        held.hold_scope("/subscriptions/a", now + 5_000);
        assert_eq!(held.when_fits(now, 1.0, "/subscriptions/a"), now + 5_000);
        assert_eq!(held.when_fits(now, 1.0, "/subscriptions/b"), now);
        held.hold_tenant(now + 7_000);
        assert_eq!(held.when_fits(now, 1.0, "/subscriptions/b"), now + 7_000);
        // What Azure said a query cost is what it counts.
        let mut settled = Pacer::default();
        let charge = settled.charge(now, 8.0);
        settled.settle(charge, 0.0);
        assert_eq!(settled.when_fits(now, 8.0, "/subscriptions/a"), now);
    }

    #[test]
    fn only_the_management_host_is_asked_for_a_next_page() {
        let management = Management {
            base: "https://management.azure.com".to_string(),
            token: "t".to_string(),
            secret: "s".to_string(),
            tenant_key: "public|tenant".to_string(),
        };
        assert!(management.is_management_url("https://management.azure.com/subscriptions/x?page=2"));
        assert!(!management.is_management_url("https://evil.example.com/subscriptions/x"));
        assert!(!management.is_management_url("not a url"));
    }

    #[tokio::test]
    async fn cost_reader_covers_pagination_204_429_headers_errors_and_budget(
    ) -> Result<(), Box<dyn std::error::Error>> {
        forget_pacers();
        let mut p = Pacer::default();
        p.charge(1_000, 2.0);
        p.hold_scope("/s", 2_000);
        p.forget(1_000 + MEMORY_MS + 10);
        assert_eq!(
            p.when_fits(1_000 + MEMORY_MS + 10, 1.0, "/s"),
            1_000 + MEMORY_MS + 10
        );

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let base_srv = base.clone();

        let app = Router::new().route(
            "/{*rest}",
            post(move |Query(q): Query<HashMap<String, String>>| {
                let hits_srv = Arc::clone(&hits_srv);
                let base_srv = base_srv.clone();
                async move {
                    let mode = q.get("mode").map(String::as_str).unwrap_or("paged");
                    match mode {
                        "paged" => {
                            let _ = hits_srv.fetch_add(1, Ordering::SeqCst);
                            (
                                StatusCode::OK,
                                [
                                    (
                                        "x-ms-ratelimit-microsoft.costmanagement-qpu-consumed",
                                        "1",
                                    ),
                                    (
                                        "x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining",
                                        "5",
                                    ),
                                ],
                                json!({
                                    "properties": {
                                        "rows": [[1.0]],
                                        "nextLink": format!("{base_srv}/subscriptions/s1/providers/Microsoft.CostManagement/query?api-version=2025-03-01&mode=page2")
                                    }
                                })
                                .to_string(),
                            )
                        }
                        "page2" => (
                            StatusCode::OK,
                            [
                                ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "1"),
                                ("x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining", "5"),
                            ],
                            json!({"properties": {"rows": [[2.0]]}}).to_string(),
                        ),
                        "evil_next" => (
                            StatusCode::OK,
                            [
                                ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "1"),
                                ("x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining", "5"),
                            ],
                            json!({
                                "properties": {
                                    "nextLink": "https://evil.example.com/steal"
                                }
                            })
                            .to_string(),
                        ),
                        "no_content" => (
                            StatusCode::NO_CONTENT,
                            [
                                ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "0"),
                                ("x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining", "5"),
                            ],
                            String::new(),
                        ),
                        "bad_json" => (
                            StatusCode::OK,
                            [
                                ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "1"),
                                ("x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining", "5"),
                            ],
                            "not json".to_string(),
                        ),
                        "forbidden" => (
                            StatusCode::FORBIDDEN,
                            [
                                ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "0"),
                                ("x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining", "5"),
                            ],
                            json!({"error": {"message": "denied secret-tok"}}).to_string(),
                        ),
                        "throttle_scope" => (
                            StatusCode::TOO_MANY_REQUESTS,
                            [
                                (
                                    "x-ms-ratelimit-microsoft.costmanagement-entity-retry-after",
                                    "1",
                                ),
                                (
                                    "x-ms-ratelimit-microsoft.costmanagement-entity-requests-remaining",
                                    "0",
                                ),
                            ],
                            "busy".to_string(),
                        ),
                        "throttle_tenant" => (
                            StatusCode::TOO_MANY_REQUESTS,
                            [
                                (
                                    "x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining",
                                    "0",
                                ),
                                (
                                    "x-ms-ratelimit-microsoft.costmanagement-qpu-remaining",
                                    "0",
                                ),
                            ],
                            "tenant busy".to_string(),
                        ),
                        _ => (
                            StatusCode::OK,
                            [
                                ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "1"),
                                ("x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining", "5"),
                            ],
                            json!({"properties": {}}).to_string(),
                        ),
                    }
                }
            }),
        );
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let budget = ReadBudget::new(50, Duration::from_secs(10));
        let reader = CostReader::new(
            &clouds,
            Management {
                base: base.clone(),
                token: "secret-tok".into(),
                secret: "app-sec".into(),
                tenant_key: format!("test-{}", uuid::Uuid::new_v4()),
            },
            &budget,
        );
        let now_before = reader.now_ms();
        assert!(reader.deadline_ms() >= now_before);
        assert!(reader.when_fits(1.0, "/subscriptions/s1").await >= now_before);

        // 1. Multi-page query follows nextLink on same host
        let mut pages = 0usize;
        let done = reader
            .query(
                "/subscriptions/s1",
                "2025-03-01&mode=paged",
                &json!({}),
                1.0,
                "cost query",
                5,
                &mut |_| pages += 1,
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(done);
        assert_eq!(pages, 2);
        assert_eq!(reader.answered_pages(), 2);

        // 2. Untrusted nextLink host stops with Ok(false)
        let evil = reader
            .query(
                "/subscriptions/s1",
                "2025-03-01&mode=evil_next",
                &json!({}),
                1.0,
                "cost query",
                5,
                &mut |_| {},
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!evil);

        // 3. 204 No Content succeeds with empty properties
        let nc = reader
            .query(
                "/subscriptions/s1",
                "2025-03-01&mode=no_content",
                &json!({}),
                1.0,
                "cost query",
                5,
                &mut |_| {},
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(nc);

        // 4. Non-JSON response & 403 error scrub token
        assert!(reader
            .query(
                "/subscriptions/s1",
                "2025-03-01&mode=bad_json",
                &json!({}),
                1.0,
                "cost query",
                5,
                &mut |_| {},
            )
            .await
            .is_err());
        let forb = reader
            .query(
                "/subscriptions/s1",
                "2025-03-01&mode=forbidden",
                &json!({}),
                1.0,
                "cost query",
                5,
                &mut |_| {},
            )
            .await;
        assert!(matches!(forb, Err(QueryError::Cloud(e)) if !e.message.contains("secret-tok")));

        // 5. Tight deadline on 429 throttle returns QueryError::Throttled (scope-only & tenant)
        let short_budget = ReadBudget::new(10, Duration::from_millis(50));
        let short_reader = CostReader::new(
            &clouds,
            Management {
                base: base.clone(),
                token: "t".into(),
                secret: "s".into(),
                tenant_key: format!("throt-{}", uuid::Uuid::new_v4()),
            },
            &short_budget,
        );
        let th1 = short_reader
            .query(
                "/subscriptions/s1",
                "2025-03-01&mode=throttle_scope",
                &json!({}),
                1.0,
                "cost query",
                2,
                &mut |_| {},
            )
            .await;
        assert!(matches!(th1, Err(QueryError::Throttled(_))));
        let th2 = short_reader
            .query(
                "/subscriptions/s2",
                "2025-03-01&mode=throttle_tenant",
                &json!({}),
                1.0,
                "cost query",
                2,
                &mut |_| {},
            )
            .await;
        assert!(matches!(th2, Err(QueryError::Throttled(_))));
        // Held tenant exceeds deadline immediately
        let th3 = short_reader
            .query(
                "/subscriptions/s2",
                "2025-03-01&mode=no_content",
                &json!({}),
                1.0,
                "cost query",
                2,
                &mut |_| {},
            )
            .await;
        assert!(matches!(th3, Err(QueryError::Throttled(_))));

        // 6. Zero call budget -> QueryError::BudgetSpent
        let zero_budget = ReadBudget::new(0, Duration::from_secs(5));
        let zero_reader = CostReader::new(
            &clouds,
            Management {
                base,
                token: "t".into(),
                secret: "s".into(),
                tenant_key: format!("zero-{}", uuid::Uuid::new_v4()),
            },
            &zero_budget,
        );
        let z = zero_reader
            .query(
                "/subscriptions/s1",
                "2025-03-01",
                &json!({}),
                1.0,
                "cost query",
                2,
                &mut |_| {},
            )
            .await;
        assert!(matches!(z, Err(QueryError::BudgetSpent)));

        // 7. Pure helpers (wait_ms RFC2822 + invalid + QueryError::from) and unreachable port error
        assert!(wait_ms(
            "retry-after",
            "Fri, 18 Dec 2026 10:05:00 GMT",
            1_797_588_000_000
        )
        .is_some());
        assert_eq!(wait_ms("x-ms-ratelimit-retry-after", "bad", 0), None);
        assert!(matches!(
            QueryError::from(ReadError::BudgetSpent),
            QueryError::BudgetSpent
        ));
        assert!(matches!(
            QueryError::from(ReadError::Cloud(CloudError::settings("s"))),
            QueryError::Cloud(_)
        ));
        let dead_reader = CostReader::new(
            &clouds,
            Management {
                base: "http://127.0.0.1:1".into(),
                token: "t".into(),
                secret: "s".into(),
                tenant_key: format!("dead-{}", uuid::Uuid::new_v4()),
            },
            &budget,
        );
        assert!(matches!(
            dead_reader
                .query(
                    "/subscriptions/s1",
                    "2025-03-01&mode=other",
                    &json!({}),
                    1.0,
                    "cost query",
                    1,
                    &mut |_| {},
                )
                .await,
            Err(QueryError::Cloud(_))
        ));
        // Hit default `_` arm on live server too so test mock has 0 missed lines
        assert!(reader
            .query(
                "/subscriptions/s1",
                "2025-03-01&mode=other",
                &json!({}),
                1.0,
                "cost query",
                1,
                &mut |_| {},
            )
            .await
            .is_ok());

        srv.abort();
        Ok(())
    }
}

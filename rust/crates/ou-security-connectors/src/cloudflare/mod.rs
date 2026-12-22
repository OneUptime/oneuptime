//! Cloudflare (`CloudflareConnector.ts`): what its firewall did at the edge, read with an API
//! token that only reads.
//!
//! The token needs two permissions: `Zone > Zone > Read` to list the zones, and
//! `Zone > Analytics > Read` on each to read its firewall events. A test asks for each in turn
//! and names the one that is missing, and the zones it is missing on.

mod analytics;
pub mod blocking;
mod client;
mod read;

use crate::catalog::Provider;
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSettings, FetchBudget,
    FetchOptions, FetchResult, FetchWindow, FieldChoice, FieldChoices, SecurityEventConnector,
    TestOptions, TestResult,
};
use analytics::Allowed;
use async_trait::async_trait;
use blocking::{check_write_access, BlockingScope};
pub use blocking::{is_blocking_ready, BlockingCheckResult, CLOUDFLARE_BLOCKING_ASN_CHECK_KEY};
use chrono::{Duration, Utc};
use client::{CloudflareClient, Failure, FailureKind, Zone};
use ou_security::log_parsers::js::{js_date_parse, js_len, js_trim};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

const AUTHENTICATION: (&str, &str) = ("authentication", "Verify the API token");
const ZONES: (&str, &str) = ("zones", "List the zones");
const READ: (&str, &str) = ("read-permission", "Read firewall events");
const PLANS: (&str, &str) = ("plan-limits", "What each zone's plan gives");
const AVAILABLE: (&str, &str) = (
    "detections-available",
    "Firewall events available to import",
);
const STEPS: [(&str, &str); 5] = [AUTHENTICATION, ZONES, READ, PLANS, AVAILABLE];

const ZONE_READ: &str = "Zone > Zone > Read";
const ANALYTICS_READ: &str = "Zone > Analytics > Read";

/// The most zones one connection reads (`CLOUDFLARE_MAX_ZONES_PER_CONNECTION`).
const MAX_ZONES: usize = 50;
const MAX_ZONE_PAGES: u64 = 4;
const MAX_ZONE_PAGES_FOR_CHOICES: u64 = 40;
const MAX_ZONES_NAMED: usize = 5;
const EXPIRES_SOON_DAYS: i64 = 14;
/// How much later than the oldest event a zone keeps a window starts: a query for the very
/// oldest second is refused by the time it runs.
const RETENTION_MARGIN: StdDuration = StdDuration::from_secs(5 * 60);

/// The connector.
#[derive(Debug)]
pub struct CloudflareConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    token: String,
    account: String,
    /// The zones to read; none for every active zone of the account.
    zones: Vec<String>,
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Settings {
    fn read(settings: &ConnectorSettings, needs_account: bool) -> Result<Self, ConnectorError> {
        let definition = Provider::Cloudflare.definition();
        let refuse = |key: &str, why: &str| {
            Err(ConnectorError::new(format!(
                "{} {why}",
                definition.field_title(key)
            )))
        };
        let token = setting_text(&settings.secrets, "apiToken");
        let account = setting_text(&settings.config, "accountId").to_lowercase();
        let mut zones: Vec<String> = Vec::new();
        for zone in setting_text(&settings.config, "zoneIds").split(',') {
            let zone = js_trim(zone).to_lowercase();
            if !zone.is_empty() && !zones.contains(&zone) {
                zones.push(zone);
            }
        }
        if token.is_empty() {
            return refuse("apiToken", "is required.");
        }
        let is_pasted_whole = token.get(..6).is_some_and(|start| {
            start.eq_ignore_ascii_case("bearer")
                && token[6..].starts_with(|c: char| c.is_whitespace())
        });
        if is_pasted_whole {
            return refuse("apiToken", "must be pasted without the 'Bearer' prefix.");
        }
        // A Global API Key reads and writes everything its user can, and cannot be revoked alone.
        if is_hex(&token, 37) {
            return refuse("apiToken", &format!("looks like a Global API Key. Create an API token instead, with only {ANALYTICS_READ} and {ZONE_READ}."));
        }
        if !(30..=200).contains(&token.len())
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return refuse(
                "apiToken",
                "must be the token value alone: letters, digits, - and _, without spaces.",
            );
        }
        if account.is_empty() {
            if needs_account {
                return refuse("accountId", "is required.");
            }
        } else if !is_hex(&account, 32) {
            return refuse(
                "accountId",
                "must be a Cloudflare account ID: 32 letters and digits.",
            );
        }
        if !zones.iter().all(|zone| is_hex(zone, 32)) {
            return refuse(
                "zoneIds",
                "must hold Cloudflare zone IDs (32 letters and digits each), separated by commas.",
            );
        }
        if zones.len() > MAX_ZONES {
            return refuse(
                "zoneIds",
                &format!(
                    "can hold at most {MAX_ZONES} zones. Add another connection for the rest."
                ),
            );
        }
        Ok(Self {
            token,
            account,
            zones,
        })
    }

    /// The zones of `found` to read, and the chosen ones that are not among them.
    fn select(&self, found: &[Zone]) -> (Vec<Zone>, Vec<String>) {
        if self.zones.is_empty() {
            let active = |zone: &&Zone| matches!(zone.status.as_str(), "" | "active");
            return (found.iter().filter(active).cloned().collect(), Vec::new());
        }
        let (mut zones, mut missing) = (Vec::new(), Vec::new());
        for id in &self.zones {
            match found.iter().find(|zone| zone.id == *id) {
                Some(zone) => zones.push(zone.clone()),
                None => missing.push(id.clone()),
            }
        }
        (zones, missing)
    }
}

/// What to do about a read that failed at `step`.
fn remedy(kind: FailureKind, step: &str) -> String {
    match kind {
        FailureKind::InvalidToken => "Cloudflare did not accept the API token. Check that you pasted the whole token (not a Global API Key), that it is active and has not expired, and that its IP filtering lets OneUptime's addresses in. Then paste it with Update credentials.".to_owned(),
        FailureKind::MissingPermission if step == ZONES.0 || step == AUTHENTICATION.0 => format!("Edit the token in Cloudflare and give it {ZONE_READ}, with the zones to import under Zone Resources."),
        FailureKind::MissingPermission => format!("Edit the token in Cloudflare and give it {ANALYTICS_READ} on the zones to import."),
        FailureKind::RateLimited => "Cloudflare is rate limiting this token: its REST API allows 1,200 requests and its GraphQL Analytics API 300 queries in five minutes, for everything the token's user runs. Wait a few minutes and test again; scheduled polls retry on their own.".to_owned(),
        FailureKind::Unavailable => "Cloudflare failed for now. Test again in a few minutes; if it persists, check cloudflarestatus.com.".to_owned(),
        FailureKind::Unreachable => "OneUptime could not get an answer from api.cloudflare.com. Check that the OneUptime API and worker processes can reach it over HTTPS, through any proxy in between.".to_owned(),
        FailureKind::BadRequest
        | FailureKind::NotFound
        | FailureKind::Busy
        | FailureKind::LimitReached
        | FailureKind::Other
            if step == AVAILABLE.0 =>
        {
            "Counting firewall events failed after they could be read. Test again; scheduled polls do not depend on this count.".to_owned()
        }
        FailureKind::BadRequest
        | FailureKind::NotFound
        | FailureKind::Busy
        | FailureKind::LimitReached
        | FailureKind::Other => "Cloudflare refused the request. Copy the message for support: the request is built by OneUptime, not from your settings.".to_owned(),
    }
}

/// `a, b and c`; at most five, and how many more.
fn name_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [first @ .., last] if names.len() <= MAX_ZONES_NAMED => {
            format!("{} and {last}", first.join(", "))
        }
        _ => format!(
            "{} and {} more",
            names[..MAX_ZONES_NAMED].join(", "),
            names.len() - MAX_ZONES_NAMED
        ),
    }
}

fn name_zones(zones: &[Zone]) -> String {
    name_list(
        &zones
            .iter()
            .map(|zone| zone.name.as_str())
            .collect::<Vec<_>>(),
    )
}

fn count_of(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// `one` for one, else `more`.
fn by_count<'a>(zones: &[Zone], one: &'a str, more: &'a str) -> &'a str {
    if zones.len() == 1 {
        one
    } else {
        more
    }
}

fn days_of(window: StdDuration) -> f64 {
    window.as_secs_f64() / 86400.0
}

/// A zone's plan and what it allows, as a check's details hold it.
fn plan_details(zone: &Zone, allowed: &Allowed) -> Value {
    let mut details = json!({
        "zone": zone.name,
        "plan": zone.plan(),
        "firewallEvents": allowed.enabled,
    });
    if let Some(kept_for) = allowed.kept_for {
        details["keepsDays"] = json!(days_of(kept_for).round() as u64);
    }
    if let Some(window) = allowed.max_window {
        details["queryReachesDays"] = json!((days_of(window) * 10.0).round() / 10.0);
    }
    if let Some(size) = allowed.max_page_size {
        details["maxPageSize"] = json!(size);
    }
    details
}

/// What each plan gives, one sentence a plan: `a.example and b.example (Pro): firewall events for
/// 31 days, up to 3 days a query.`
fn plan_sentence(zones: &[(Zone, Allowed)]) -> String {
    let mut groups: Vec<((String, String), Vec<&str>)> = Vec::new();
    for (zone, allowed) in zones.iter().filter(|(_, allowed)| allowed.enabled) {
        let mut gives = Vec::new();
        if let Some(kept_for) = allowed.kept_for {
            let days = days_of(kept_for).round();
            gives.push(format!("firewall events for {days} days"));
        }
        if let Some(window) = allowed.max_window {
            let days = (days_of(window) * 10.0).round() / 10.0;
            gives.push(format!("up to {days} days a query"));
        }
        if gives.is_empty() {
            gives.push("firewall events".to_owned());
        }
        let plan = match zone.plan() {
            "" => "Unknown",
            plan => plan,
        };
        let key = (plan.to_owned(), gives.join(", "));
        match groups.iter_mut().find(|(group, _)| *group == key) {
            Some((_, names)) => names.push(&zone.name),
            None => groups.push((key, vec![&zone.name])),
        }
    }
    if groups.is_empty() {
        return "Cloudflare gave no plan limits.".to_owned();
    }
    groups
        .iter()
        .map(|((plan, gives), names)| format!("{} ({plan}): {gives}.", name_list(names)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The checks of a test, each later one not made once one fails, so the report names one cause.
#[derive(Default)]
struct Report(Vec<ConnectorCheck>);

impl Report {
    fn add(&mut self, step: (&str, &str), status: CheckStatus, started: Instant, said: &str) {
        self.0
            .push(ConnectorCheck::new(step.0, step.1, status, started, said));
    }

    /// What to do about the last check.
    fn remedy(&mut self, remediation: impl Into<String>) {
        if let Some(last) = self.0.last_mut() {
            last.remediation = Some(remediation.into());
        }
    }

    fn details(&mut self, details: Value) {
        if let Some(last) = self.0.last_mut() {
            last.details = Some(details);
        }
    }

    /// Ends the report at the last check: the steps after it are not asked, for `why`.
    fn end(mut self, why: &str) -> TestResult {
        let after = self.0.last().map(|check| check.key.clone());
        let done = STEPS
            .iter()
            .position(|step| Some(step.0) == after.as_deref());
        for step in STEPS.iter().skip(done.map_or(0, |done| done + 1)) {
            self.0.push(ConnectorCheck::skipped(step.0, step.1, why));
        }
        self.0.into()
    }

    fn fail(
        mut self,
        step: (&str, &str),
        started: Instant,
        failure: &Failure,
        why: &str,
    ) -> TestResult {
        self.add(step, CheckStatus::Fail, started, failure.error.message());
        self.remedy(remedy(failure.kind, step.0));
        self.end(why)
    }
}

impl CloudflareConnector {
    /// The connector, asking Cloudflare through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }

    fn client(&self, settings: &Settings, timeout: StdDuration) -> CloudflareClient {
        CloudflareClient::new(settings.token.clone(), Arc::clone(&self.transport), timeout)
    }

    /// The zones a test goes on with, or the report it ends at.
    async fn zones_to_test(
        client: &CloudflareClient,
        settings: &Settings,
        mut report: Report,
    ) -> Result<(Vec<Zone>, Report), TestResult> {
        let started = Instant::now();
        let found = match client.zones(&settings.account, MAX_ZONE_PAGES).await {
            Ok(found) => found,
            Err(failure) => {
                let why = "Skipped because the zones could not be listed.";
                return Err(report.fail(ZONES, started, &failure, why));
            }
        };
        let (zones, missing) = settings.select(&found);
        let (said, remediation, why) = if found.is_empty() {
            (
                "The API token reads no zone in this account. Either the token lacks Zone > Zone > Read, or its zone resources leave out every zone of the account.".to_owned(),
                format!("Edit the token in Cloudflare: give it {ZONE_READ} and {ANALYTICS_READ}, and under Zone Resources include the zones to import (or all zones of the account)."),
                "Skipped because no zone could be listed.",
            )
        } else if !missing.is_empty() {
            (
                format!("The API token no longer reads {}: {}. The zone was deleted, moved to another account, or left out of the token's zone resources.", count_of(missing.len(), "chosen zone"), missing.join(", ")),
                format!("Edit the connection and choose the zones again, or give the token {ZONE_READ} on these zones."),
                "Skipped because a chosen zone could not be found.",
            )
        } else if zones.len() > MAX_ZONES {
            (
                format!("The account has {} active zones; one connection reads at most {MAX_ZONES}.", zones.len()),
                format!("Edit the connection and choose up to {MAX_ZONES} zones, and add another connection for the rest."),
                "Skipped because the connection names too many zones.",
            )
        } else if zones.is_empty() {
            (
                "The account has no active zone: Cloudflare acts on requests to a zone only once its nameservers point at Cloudflare.".to_owned(),
                "Finish adding a zone in Cloudflare, or choose another account.".to_owned(),
                "Skipped because there is no zone to read.",
            )
        } else {
            let reads_every_zone = settings.zones.is_empty();
            let which = if reads_every_zone {
                " (every active zone of the account)"
            } else {
                ""
            };
            let said = format!(
                "The API token reads {}{which}: {}.",
                count_of(zones.len(), "zone"),
                name_zones(&zones)
            );
            report.add(ZONES, CheckStatus::Pass, started, &said);
            report.details(json!({ "zoneCount": zones.len(), "readsEveryZone": reads_every_zone }));
            return Ok((zones, report));
        };
        report.add(ZONES, CheckStatus::Fail, started, &said);
        report.remedy(remediation);
        Err(report.end(why))
    }

    /// The zones' plans, when the token reads the events of all, or the report the test ends at.
    async fn plans_to_test(
        client: &CloudflareClient,
        zones: Vec<Zone>,
        mut report: Report,
    ) -> Result<(Vec<(Zone, Allowed)>, Report), TestResult> {
        let started = Instant::now();
        let ids: Vec<String> = zones.iter().map(|zone| zone.id.clone()).collect();
        let reading = match client.allowed(&ids).await {
            Ok(reading) => reading,
            Err(failure) => {
                let why = "Skipped because firewall events could not be read.";
                return Err(report.fail(READ, started, &failure, why));
            }
        };
        let refused: Vec<Zone> = zones
            .iter()
            .filter(|zone| reading.refused.contains(&zone.id))
            .cloned()
            .collect();
        if !refused.is_empty() {
            let said = format!(
                "The API token cannot read the analytics of {}: it lacks {ANALYTICS_READ} there.",
                name_zones(&refused)
            );
            report.add(READ, CheckStatus::Fail, started, &said);
            report.remedy(format!("Edit the token in Cloudflare and give it {ANALYTICS_READ} on {}, or choose only the zones it can read.", by_count(&refused, "this zone", "these zones")));
            let names: Vec<&str> = refused.iter().map(|zone| zone.name.as_str()).collect();
            report.details(json!({ "missingPermission": ANALYTICS_READ, "zones": names }));
            return Err(report.end("Skipped because a zone's firewall events could not be read."));
        }
        let which = match zones.len() {
            1 => "the zone".to_owned(),
            count => format!("all {count} zones"),
        };
        let said = format!(
            "The API token reads the firewall events of {which} through the GraphQL Analytics API."
        );
        report.add(READ, CheckStatus::Pass, started, &said);
        let plans = zones
            .into_iter()
            .map(|zone| {
                let allowed = reading.of(&zone.id);
                (zone, allowed)
            })
            .collect();
        Ok((plans, report))
    }
}

/// How many firewall events there are to import.
async fn available(client: &CloudflareClient, plans: &[(Zone, Allowed)], report: &mut Report) {
    let started = Instant::now();
    let offered: Vec<&(Zone, Allowed)> = plans
        .iter()
        .filter(|(_, allowed)| allowed.enabled)
        .collect();
    let ids: Vec<String> = offered.iter().map(|(zone, _)| zone.id.clone()).collect();
    // A plan that keeps less than a week is asked for what it keeps.
    let week = StdDuration::from_secs(7 * 86400);
    let reach = offered
        .iter()
        .flat_map(|(_, allowed)| [allowed.kept_for, allowed.max_window])
        .flatten()
        .map(|reach| reach.saturating_sub(RETENTION_MARGIN))
        .fold(week, StdDuration::min);
    let now = Utc::now();
    let since = |reach: StdDuration| FetchWindow {
        start: now - Duration::from_std(reach).unwrap_or_default(),
        end: now,
    };
    let counted = async {
        let day = client
            .count(&ids, since(StdDuration::from_secs(86400)))
            .await?;
        Ok::<_, Failure>((day, client.count(&ids, since(reach)).await?))
    };
    let (day, all) = match counted.await {
        Ok(counted) => counted,
        Err(failure) => {
            report.add(
                AVAILABLE,
                CheckStatus::Fail,
                started,
                failure.error.message(),
            );
            return report.remedy(remedy(failure.kind, AVAILABLE.0));
        }
    };
    let label = if reach >= week {
        "the last 7 days".to_owned()
    } else {
        format!("the last {} days", days_of(reach).round().max(1.0))
    };
    if day == 0 && all == 0 {
        let which = if plans.len() == 1 {
            "this zone"
        } else {
            "these zones"
        };
        let said = format!("Cloudflare's firewall acted on no request in {which} in {label}. Polling imports firewall events as they happen.");
        report.add(AVAILABLE, CheckStatus::Warn, started, &said);
        report.remedy("A zone behind Cloudflare usually sees a blocked or challenged request every day. Check that the zone's traffic goes through Cloudflare (its DNS records are proxied), and that the WAF's rules are on.");
    } else {
        let said = format!("About {day} firewall events in the last 24 hours and about {all} in {label}. Cloudflare samples busy zones, so these counts are estimates.");
        report.add(AVAILABLE, CheckStatus::Pass, started, &said);
    }
    report.details(json!({ "aboutLast24h": day, "aboutLast7d": all }));
}

#[async_trait]
impl SecurityEventConnector for CloudflareConnector {
    /// Fifty zones at a query each, a few pages for a busy one and the reads of the zones and
    /// their plans: well inside Cloudflare's 300 queries in five minutes, and leaving the import
    /// room inside the job's ten minutes.
    fn fetch_budget(&self) -> FetchBudget {
        FetchBudget {
            max_requests: Some(120),
            max_events: Some(20_000),
            max_duration: Some(StdDuration::from_secs(4 * 60)),
        }
    }

    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings, true).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        let mut report = Report::default();
        let started = Instant::now();
        let parsed = match Settings::read(settings, true) {
            Ok(parsed) => parsed,
            Err(error) => {
                report.add(AUTHENTICATION, CheckStatus::Fail, started, error.message());
                report.remedy(
                    "Correct the highlighted setting and test again. Nothing was contacted.",
                );
                return report.end("Skipped because the configuration is invalid.");
            }
        };
        let client = self.client(&parsed, options.request_timeout);
        let token = match client.verify_token(&parsed.account).await {
            Ok(token) => token,
            Err(failure) => {
                let why = "Skipped because the API token was not accepted.";
                return report.fail(AUTHENTICATION, started, &failure, why);
            }
        };
        if token.status != "active" {
            let said = format!(
                "Cloudflare knows the API token, but it is {}.",
                token.status
            );
            report.add(AUTHENTICATION, CheckStatus::Fail, started, &said);
            report.remedy("Create a new API token (or roll this one) in Cloudflare under My Profile > API Tokens, or the account's API Tokens, and paste it with Update credentials.");
            return report.end("Skipped because the API token is not active.");
        }
        let expires = token.expires_on.as_deref().and_then(js_date_parse);
        let expires_soon =
            expires.is_some_and(|at| at - Utc::now() < Duration::days(EXPIRES_SOON_DAYS));
        let (status, said) = match expires {
            Some(at) if expires_soon => (
                CheckStatus::Warn,
                format!(
                    "Cloudflare accepted the API token. It expires at {}.",
                    iso(at)
                ),
            ),
            Some(at) => (
                CheckStatus::Pass,
                format!(
                    "Cloudflare accepted the API token. It expires at {}.",
                    iso(at)
                ),
            ),
            None => (
                CheckStatus::Pass,
                "Cloudflare accepted the API token. It does not expire.".to_owned(),
            ),
        };
        report.add(AUTHENTICATION, status, started, &said);
        if expires_soon {
            report.remedy("Roll the token in Cloudflare before it expires, or create one without an end date, and paste it with Update credentials. An expired token stops every poll.");
        }
        report.details(json!({ "tokenOwner": token.owner }));

        let (zones, report) = match Self::zones_to_test(&client, &parsed, report).await {
            Ok(tested) => tested,
            Err(ended) => return ended,
        };
        let (plans, mut report) = match Self::plans_to_test(&client, zones, report).await {
            Ok(tested) => tested,
            Err(ended) => return ended,
        };

        let started = Instant::now();
        let not_offered: Vec<Zone> = plans
            .iter()
            .filter(|(_, allowed)| !allowed.enabled)
            .map(|(zone, _)| zone.clone())
            .collect();
        if not_offered.is_empty() {
            report.add(PLANS, CheckStatus::Pass, started, &plan_sentence(&plans));
        } else {
            let said = format!(
                "Cloudflare does not offer firewall events through its API for {} on {}. {}",
                name_zones(&not_offered),
                by_count(&not_offered, "its plan", "their plans"),
                plan_sentence(&plans)
            );
            report.add(PLANS, CheckStatus::Warn, started, &said);
            report.remedy("Those zones are skipped until Cloudflare offers their firewall events. Every plan has had them for 31 days; check the zone's plan in Cloudflare.");
        }
        let details: Vec<Value> = plans
            .iter()
            .map(|(zone, allowed)| plan_details(zone, allowed))
            .collect();
        report.details(json!({ "zones": details }));

        if let Some(blocking) = &settings.blocking {
            let scope = BlockingScope {
                project_id: &blocking.project_id,
                account_id: &parsed.account,
                read_zone_ids: &parsed.zones,
                block_zone_ids: &blocking.zone_ids,
            };
            report
                .0
                .extend(check_write_access(&client, &scope).await.checks);
        }
        if !options.skip_availability {
            available(&client, &plans, &mut report).await;
        }
        report.0.into()
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let parsed = Settings::read(settings, true)?;
        let client = self.client(&parsed, options.request_timeout);
        read::Read::new(&client, &parsed, window, options)
            .run()
            .await
    }

    /// The accounts and zones the token reads. The zones carry their account, so this asks for
    /// nothing beyond the permission to list them.
    async fn list_field_choices(
        &self,
        settings: &ConnectorSettings,
        request_timeout: StdDuration,
    ) -> Result<Option<FieldChoices>, ConnectorError> {
        let parsed = Settings::read(settings, false)?;
        let client = self.client(&parsed, request_timeout);
        let found = client
            .zones("", MAX_ZONE_PAGES_FOR_CHOICES)
            .await
            .map_err(|failure| {
                ConnectorError::new(match failure.kind {
                    FailureKind::InvalidToken => "Cloudflare did not accept the API token. Check that you pasted the whole token and that it is still active.".to_owned(),
                    FailureKind::MissingPermission => format!("The API token cannot list zones. Give it {ZONE_READ}, then try again."),
                    FailureKind::RateLimited => "Cloudflare is rate limiting this token. Wait a few minutes and try again.".to_owned(),
                    _ => format!("Cloudflare could not be read: {}", failure.error),
                })
            })?;
        if found.is_empty() {
            return Err(ConnectorError::new(format!("The API token reads no zone. Give it {ZONE_READ} and {ANALYTICS_READ} on the zones to import, then try again.")));
        }
        let mut accounts: BTreeMap<&str, &str> = BTreeMap::new();
        for zone in found.iter().filter(|zone| !zone.account_id.is_empty()) {
            let name = match zone.account_name.as_str() {
                "" => zone.account_id.as_str(),
                name => name,
            };
            accounts.entry(&zone.account_id).or_insert(name);
        }
        let by_label = |mut choices: Vec<FieldChoice>| {
            choices
                .sort_by_cached_key(|choice| (choice.label.to_lowercase(), choice.label.clone()));
            choices
        };
        let said = |text: &str| (js_len(text) > 0).then(|| text.to_owned());
        let accounts = accounts
            .into_iter()
            .map(|(id, name)| FieldChoice {
                value: id.to_owned(),
                label: name.to_owned(),
                description: None,
                parent_value: None,
            })
            .collect();
        let zones = found
            .iter()
            .map(|zone| FieldChoice {
                value: zone.id.clone(),
                label: zone.name.clone(),
                description: said(zone.plan()),
                parent_value: said(&zone.account_id),
            })
            .collect();
        Ok(Some(BTreeMap::from([
            ("accountId".to_owned(), by_label(accounts)),
            ("zoneIds".to_owned(), by_label(zones)),
        ])))
    }
}

/// Checks how Cloudflare blocking would be set up and whether the connection's API token (or a
/// newly pasted one merged into `settings`) holds the write permissions it needs
/// (`CloudflareBlockingControl.check`).
///
/// # Errors
///
/// When `settings` fails Cloudflare credential/account validation.
pub async fn check_blocking_write_access(
    settings: &ConnectorSettings,
    project_id: &str,
    block_zone_ids: &[String],
    transport: Arc<dyn ConnectorTransport>,
    request_timeout: StdDuration,
) -> Result<BlockingCheckResult, ConnectorError> {
    let parsed = Settings::read(settings, true)?;
    let client = CloudflareClient::new(parsed.token, transport, request_timeout);
    let scope = BlockingScope {
        project_id,
        account_id: &parsed.account,
        read_zone_ids: &parsed.zones,
        block_zone_ids,
    };
    Ok(check_write_access(&client, &scope).await)
}

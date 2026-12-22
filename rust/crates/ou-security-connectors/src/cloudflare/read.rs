//! One read of a window (`CloudflareConnector.fetchEvents`): each zone's firewall events by when
//! they happened at the edge, oldest first, a page per zone in turn, so a busy zone cannot spend
//! the read before a quiet one has been read once.
//!
//! When a bound stops it, the next goes on from the oldest place among the zones it did not
//! finish: everything before it has been read in every zone. A zone the token may no longer read
//! does not hold the others up: its events are said not to be imported.

use super::analytics::{Allowed, EventKey};
use super::client::{CloudflareClient, Failure, FailureKind, Zone};
use super::{
    by_count, count_of, name_zones, Settings, ANALYTICS_READ, MAX_ZONES, MAX_ZONE_PAGES, PLANS,
    READ, RETENTION_MARGIN, ZONE_READ,
};
use crate::redaction::redact_text;
use crate::{
    iso, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample, FetchFailureSummary,
    FetchOptions, FetchResult, FetchWindow,
};
use chrono::{DateTime, Duration, Utc};
use ou_security::connector_normalizers::cloudflare as normalizer;
use ou_security::edge_action::read_edge_sample_interval;
use ou_security::log_parsers::helpers::{parse_event_time, read_value};
use ou_security::log_parsers::json::JsObject;
use serde_json::{json, Map, Value};
use std::collections::{HashSet, VecDeque};
use std::time::{Duration as StdDuration, Instant};

/// How one zone's read goes.
struct ZoneRead {
    zone: Zone,
    context: normalizer::CloudflareZone,
    fields: String,
    page_size: usize,
    /// What is left to read: a plan allows so many days a query.
    windows: VecDeque<FetchWindow>,
    after: Option<EventKey>,
    /// When the last event read happened.
    read_to: Option<DateTime<Utc>>,
}

/// What stops a read before its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Requests,
    Events,
    Time,
    RateLimit(Option<StdDuration>),
}

pub(super) struct Read<'a> {
    client: &'a CloudflareClient,
    settings: &'a Settings,
    window: FetchWindow,
    options: &'a FetchOptions,
    started: Instant,
    result: FetchResult,
    seen: HashSet<String>,
    refused: Vec<Zone>,
    let_through: u64,
    sampled: u64,
    estimated: u64,
}

fn seconds(wait: StdDuration) -> u64 {
    wait.as_millis().div_ceil(1000) as u64
}

/// `31 days`, `1 day`, `6 hours`.
fn span_in_words(span: StdDuration) -> String {
    let seconds = span.as_secs_f64();
    if seconds >= 86400.0 {
        count_of((seconds / 86400.0).round() as usize, "day")
    } else {
        count_of((seconds / 3600.0).round().max(1.0) as usize, "hour")
    }
}

impl<'a> Read<'a> {
    pub(super) fn new(
        client: &'a CloudflareClient,
        settings: &'a Settings,
        window: FetchWindow,
        options: &'a FetchOptions,
    ) -> Self {
        Self {
            client,
            settings,
            window,
            options,
            started: Instant::now(),
            result: FetchResult {
                complete: true,
                ..FetchResult::default()
            },
            seen: HashSet::new(),
            refused: Vec::new(),
            let_through: 0,
            sampled: 0,
            estimated: 0,
        }
    }

    /// Reads the window.
    ///
    /// # Errors
    ///
    /// When Cloudflare could not be read, with what had been read by then.
    pub(super) async fn run(mut self) -> Result<FetchResult, ConnectorError> {
        match self.read().await {
            Ok(details) => {
                self.result.request_count = self.client.request_count();
                self.result.details = Some(details);
                Ok(self.result)
            }
            Err(failure) => {
                let details = self.counts();
                Err((*failure.error).with_summary(FetchFailureSummary {
                    warnings: self.result.warnings,
                    request_count: self.client.request_count(),
                    fetched_count: self.result.fetched_count,
                    details: Some(details),
                }))
            }
        }
    }

    fn counts(&self) -> Map<String, Value> {
        Map::from_iter([
            (
                "letThroughWithoutAttack".to_owned(),
                json!(self.let_through),
            ),
            ("sampledEvents".to_owned(), json!(self.sampled)),
            ("estimatedRequests".to_owned(), json!(self.estimated)),
        ])
    }

    async fn read(&mut self) -> Result<Map<String, Value>, Failure> {
        let found = self
            .client
            .zones(&self.settings.account, MAX_ZONE_PAGES)
            .await?;
        let (zones, missing) = self.settings.select(&found);
        let named = missing.join(", ");
        if zones.len() > MAX_ZONES {
            return Err(Failure::new(FailureKind::Other, format!("The account has {} active zones; one Cloudflare connection reads at most {MAX_ZONES}. Edit the connection and choose up to {MAX_ZONES} zones, and add another connection for the rest.", zones.len())));
        }
        if zones.is_empty() {
            return Err(Failure::new(
                FailureKind::Other,
                if missing.is_empty() {
                    "The API token reads no active zone in this account. Edit the connection, or give the token Zone > Zone > Read on the account's zones.".to_owned()
                } else {
                    format!("The API token no longer reads the chosen zones ({named}). Edit the connection and choose the zones again, or give the token {ZONE_READ} on them.")
                },
            ));
        }
        if !missing.is_empty() {
            self.result.complete = false;
            let gone = count_of(missing.len(), "chosen zone");
            self.result.warnings.push(format!("The API token no longer reads {gone} ({named}); their firewall events were not imported. Edit the connection and choose the zones again."));
        }

        let ids: Vec<String> = zones.iter().map(|zone| zone.id.clone()).collect();
        let reading = self.client.allowed(&ids).await?;
        let (mut reads, mut not_offered) = (Vec::new(), Vec::new());
        for zone in zones {
            let allowed = reading.of(&zone.id);
            if reading.refused.contains(&zone.id) {
                self.refused.push(zone);
            } else if !allowed.enabled {
                not_offered.push(zone);
            } else if let Some(read) = self.plan(zone, &allowed) {
                reads.push(read);
            }
        }
        if reads.is_empty() && !self.refused.is_empty() {
            return Err(Failure::new(FailureKind::MissingPermission, format!("The API token cannot read the analytics of {}: it lacks {ANALYTICS_READ}. Give it that permission on the zones to import.", name_zones(&self.refused))));
        }
        if !not_offered.is_empty() {
            let said = format!(
                "Cloudflare does not offer firewall events through its API for {}; {} skipped.",
                name_zones(&not_offered),
                by_count(&not_offered, "it was", "they were")
            );
            self.check(PLANS.0, "Zones whose plan has no firewall events", CheckStatus::Warn, &said, Some("Every plan has had firewall events for 31 days; check the zone's plan in Cloudflare.".to_owned()));
        }
        let names: Vec<String> = reads
            .iter()
            .map(|read| match read.zone.plan() {
                "" => read.zone.name.clone(),
                plan => format!("{} · {plan}", read.zone.name),
            })
            .collect();

        let stop = self.read_zones(&mut reads).await?;
        self.say_refused();
        if let Some(stop) = stop {
            self.say_stopped(stop, &reads)?;
        } else if !self.refused.is_empty() || !missing.is_empty() {
            // What could be read was read to the end: the next poll goes on, and what was not is
            // recovered by importing the range once the token reads it.
            self.result.complete = false;
            self.result.resume_after = Some(self.window.end);
        }
        if self.let_through > 0 {
            let said = format!("{} requests that a skip or allow rule of yours let through carried no attack, and were left out.", self.let_through);
            self.check(
                "let-through",
                "Requests your own rules let through",
                CheckStatus::Pass,
                &said,
                None,
            );
        }

        let named =
            |zones: &[Zone]| -> Vec<Value> { zones.iter().map(|zone| json!(zone.name)).collect() };
        let mut details = self.counts();
        details.insert(
            "readsEveryZone".to_owned(),
            json!(self.settings.zones.is_empty()),
        );
        details.insert("zonesRead".to_owned(), json!(names));
        if !self.refused.is_empty() {
            details.insert("unreadableZones".to_owned(), json!(named(&self.refused)));
        }
        if !not_offered.is_empty() {
            details.insert(
                "zonesWithoutFirewallEvents".to_owned(),
                json!(named(&not_offered)),
            );
        }
        Ok(details)
    }

    fn check(
        &mut self,
        key: &str,
        name: &str,
        status: CheckStatus,
        said: &str,
        remediation: Option<String>,
    ) {
        let mut check = ConnectorCheck::new(key, name, status, self.started, said);
        check.remediation = remediation;
        self.result.checks.push(check);
    }

    /// What to read of a zone: the part of the window its plan keeps, in queries no wider than it
    /// allows. `None` for nothing.
    fn plan(&mut self, zone: Zone, allowed: &Allowed) -> Option<ZoneRead> {
        let now = Utc::now();
        let mut start = self.window.start;
        let end = self.window.end.min(now);
        if let Some(kept_for) = allowed.kept_for {
            let oldest =
                now - Duration::from_std(kept_for.saturating_sub(RETENTION_MARGIN)).ok()?;
            if start < oldest {
                self.result.warnings.push(format!("Cloudflare keeps {}'s firewall events for {}; the part of the window before {} could not be read there.", zone.name, span_in_words(kept_for), iso(oldest)));
                start = oldest;
            }
        }
        let widest = allowed
            .max_window
            .and_then(|widest| Duration::from_std(widest).ok())
            .unwrap_or(end - start);
        let mut windows = VecDeque::new();
        while start < end {
            let next = (start + widest).min(end);
            windows.push_back(FetchWindow { start, end: next });
            start = next;
        }
        (!windows.is_empty()).then(|| ZoneRead {
            context: normalizer::CloudflareZone {
                tag: zone.id.clone(),
                name: zone.name.clone(),
            },
            zone,
            fields: allowed.fields(),
            page_size: allowed.page_size(self.options.max_events),
            windows,
            after: None,
            read_to: None,
        })
    }

    /// Reads a page of each zone in turn until every one is read, or a bound stops it.
    async fn read_zones(&mut self, reads: &mut [ZoneRead]) -> Result<Option<Stop>, Failure> {
        while reads.iter().any(|read| !read.windows.is_empty()) {
            for read in reads.iter_mut() {
                let Some(window) = read.windows.front().copied() else {
                    continue;
                };
                if self.client.request_count() >= self.options.max_requests {
                    return Ok(Some(Stop::Requests));
                }
                if self
                    .options
                    .max_duration
                    .is_some_and(|most| self.started.elapsed() >= most)
                {
                    return Ok(Some(Stop::Time));
                }
                let page = self
                    .client
                    .events(
                        &read.zone.id,
                        window,
                        &read.fields,
                        read.page_size,
                        read.after.as_ref(),
                    )
                    .await;
                let rows = match page {
                    Ok(rows) => rows,
                    Err(failure) if failure.kind == FailureKind::RateLimited => {
                        return Ok(Some(Stop::RateLimit(failure.wait)))
                    }
                    Err(failure) if failure.kind == FailureKind::MissingPermission => {
                        read.windows.clear();
                        self.refused.push(read.zone.clone());
                        continue;
                    }
                    Err(failure) => return Err(failure),
                };
                if !self.keep(read, &rows) {
                    return Ok(Some(Stop::Events));
                }
                let last = rows.last().and_then(EventKey::of);
                if last.is_some() && last == read.after {
                    self.result.warnings.push(format!("Cloudflare returned the same page of {}'s firewall events twice; the rest of its window was not read.", read.zone.name));
                    self.result.complete = false;
                    read.windows.clear();
                } else if rows.len() < read.page_size || last.is_none() {
                    read.windows.pop_front();
                    read.after = None;
                } else {
                    read.after = last;
                }
            }
        }
        Ok(None)
    }

    /// Takes a page's rows in; false when there are more than a read takes.
    fn keep(&mut self, read: &mut ZoneRead, rows: &[JsObject]) -> bool {
        for row in rows {
            if !normalizer::is_recognized(row) {
                self.result.rejected_count += 1;
                continue;
            }
            let uid = normalizer::event_uid(row, &read.context);
            if self.seen.contains(&uid) {
                continue;
            }
            if self.result.fetched_count >= self.options.max_events as u64 {
                return false;
            }
            self.seen.insert(uid);
            self.result.fetched_count += 1;
            read.read_to = parse_event_time(read_value(row, "datetime")).or(read.read_to);
            let stands_for = read_edge_sample_interval(read_value(row, "sampleInterval"));
            self.estimated += stands_for;
            self.sampled += u64::from(stands_for > 1);
            if !normalizer::is_security_relevant(row) {
                self.let_through += 1;
                continue;
            }
            let event = normalizer::normalize(row, &read.context);
            if self.result.samples.len() < self.options.sample_limit {
                let at = Some(iso(event.time));
                self.result.samples.push(ConnectorSample {
                    id: redact_text(&event.event_uid),
                    title: redact_text(&event.message),
                    severity: event.severity_name.clone(),
                    created_time: at.clone(),
                    event_time: at,
                    is_alert: None,
                });
            }
            self.result.events.push(event);
        }
        true
    }

    fn say_refused(&mut self) {
        if self.refused.is_empty() {
            return;
        }
        let names = name_zones(&self.refused);
        let said = format!("The API token cannot read the analytics of {names}; {} firewall events in this window were not imported.", by_count(&self.refused, "its", "their"));
        let remedy = format!("Give the token {ANALYTICS_READ} on {}, then use Import this time range to recover the window.", by_count(&self.refused, "this zone", "these zones"));
        self.check(READ.0, READ.1, CheckStatus::Warn, &said, Some(remedy));
        self.result.warnings.push(format!("The API token cannot read the analytics of {names} (it lacks {ANALYTICS_READ}); firewall events from {} to {} there were not imported. Give the token that permission, then use Import this time range to recover them.", iso(self.window.start), iso(self.window.end)));
    }

    /// Says what stopped the read and where the next goes on from: the oldest place among the
    /// zones left unfinished, when each was read at all.
    fn say_stopped(&mut self, stop: Stop, reads: &[ZoneRead]) -> Result<(), Failure> {
        self.result.complete = false;
        let places: Option<Vec<DateTime<Utc>>> = reads
            .iter()
            .filter(|read| !read.windows.is_empty())
            .map(|read| read.read_to)
            .collect();
        let resume = places.and_then(|places| places.into_iter().min());
        let why = match stop {
            Stop::Requests => format!(
                "Stopped after {} requests with firewall events still unread.",
                self.options.max_requests
            ),
            Stop::Events => format!(
                "Stopped after reading {} firewall events; the window holds more.",
                self.options.max_events
            ),
            Stop::Time => format!(
                "Stopped after {} seconds with firewall events still unread.",
                self.options
                    .max_duration
                    .unwrap_or_default()
                    .as_secs_f64()
                    .round()
            ),
            Stop::RateLimit(wait) if resume.is_none() => {
                let asked = wait
                    .map(|wait| format!(" (Cloudflare asked to wait {} seconds)", seconds(wait)))
                    .unwrap_or_default();
                return Err(Failure::new(FailureKind::RateLimited, format!("Cloudflare's rate limit stopped the read before every zone was read{asked}. The next poll reads the same window again.")));
            }
            Stop::RateLimit(wait) => {
                let asked = wait
                    .map(|wait| format!(" (it asked to wait {} seconds)", seconds(wait)))
                    .unwrap_or_default();
                format!("Cloudflare's rate limit stopped the read{asked}.")
            }
        };
        self.result.resume_after = resume;
        self.result.warnings.push(match resume {
            Some(at) => format!("{why} Every zone was read up to {}.", iso(at)),
            None => {
                format!("{why} Not every zone could be read once, so no resume point is reported.")
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloudflare::Settings;
    use crate::testing::{answer, FakeApi};
    use crate::transport::HttpBody;
    use crate::FetchPurpose;
    use serde_json::json;
    use std::time::Duration as StdDuration;

    fn fetch_opts(
        max_requests: u64,
        max_events: usize,
        max_duration: Option<StdDuration>,
    ) -> FetchOptions {
        FetchOptions {
            max_requests,
            max_events,
            max_duration,
            request_timeout: StdDuration::from_secs(5),
            sample_limit: 5,
            purpose: FetchPurpose::Poll,
            poll_interval_in_minutes: 5,
        }
    }

    #[tokio::test]
    async fn cloudflare_read_covers_zone_limits_not_offered_missing_and_stop_reasons() {
        let z1 = "11111111111111111111111111111111";
        let z2 = "22222222222222222222222222222222";
        let now = Utc::now();
        let window = FetchWindow {
            start: now - Duration::minutes(10),
            end: now,
        };

        // Case 1: too many zones (> MAX_ZONES)
        let many_zones: Vec<Value> = (0..=MAX_ZONES)
            .map(|i| json!({ "id": format!("{i:032x}"), "name": format!("z{i}.example"), "status": "active", "plan": { "name": "Pro" } }))
            .collect();
        let api_many = FakeApi::new(move |_, _| {
            Ok(answer(
                200,
                &json!({ "success": true, "result": many_zones, "result_info": { "page": 1, "total_pages": 1 } }),
            ))
        });
        let settings = Settings {
            account: "acct".to_owned(),
            token: "tok".to_owned(),
            zones: Vec::new(),
        };
        let client_many =
            CloudflareClient::new("tok".to_owned(), api_many, StdDuration::from_secs(5));
        let opts = fetch_opts(10, 100, None);
        let err = Read::new(&client_many, &settings, window, &opts)
            .run()
            .await
            .err();
        assert!(err.is_some_and(|e| e.message().contains("at most")));

        // Case 2: zero active zones
        let api_empty = FakeApi::new(|_, _| {
            Ok(answer(
                200,
                &json!({ "success": true, "result": [], "result_info": { "page": 1, "total_pages": 1 } }),
            ))
        });
        let client_empty =
            CloudflareClient::new("tok".to_owned(), api_empty, StdDuration::from_secs(5));
        assert!(Read::new(&client_empty, &settings, window, &opts)
            .run()
            .await
            .is_err());

        // Case 3: chosen zones missing
        let settings_missing = Settings {
            account: "acct".to_owned(),
            token: "tok".to_owned(),
            zones: vec![z1.to_owned()],
        };
        assert!(Read::new(&client_empty, &settings_missing, window, &opts)
            .run()
            .await
            .is_err());

        // Case 4: one zone not_offered, one zone readable, one chosen zone missing + Stop::Events
        let api_mix = FakeApi::new(move |req, _| {
            if req.url.contains("/zones") {
                return Ok(answer(
                    200,
                    &json!({
                        "success": true,
                        "result": [
                            { "id": z1, "name": "a.example", "status": "active", "plan": { "name": "Pro" } },
                            { "id": z2, "name": "b.example", "status": "active", "plan": { "name": "Free" } }
                        ],
                        "result_info": { "page": 1, "total_pages": 1 }
                    }),
                ));
            }
            let text = match &req.body {
                Some(HttpBody::Text(t)) => t.as_str(),
                _ => "",
            };
            if text.contains("OneUptimeFirewallEventSettings") {
                return Ok(answer(
                    200,
                    &json!({
                        "data": {
                            "viewer": {
                                "zones": [
                                    { "zoneTag": z1, "settings": { "firewallEventsAdaptive": { "enabled": true, "maxDuration": 3600, "maxNumberOfFields": 20, "maxPageSize": 100 } } },
                                    { "zoneTag": z2, "settings": { "firewallEventsAdaptive": { "enabled": false } } }
                                ]
                            }
                        }
                    }),
                ));
            }
            Ok(answer(
                200,
                &json!({
                    "data": {
                        "viewer": {
                            "zones": [{
                                "zoneTag": z1,
                                "firewallEventsAdaptive": [
                                    { "datetime": iso(now - Duration::minutes(2)), "rayName": "ray1", "matchIndex": 0, "action": "block", "source": "waf", "clientIP": "1.2.3.4" },
                                    { "datetime": iso(now - Duration::minutes(1)), "rayName": "ray2", "matchIndex": 0, "action": "block", "source": "waf", "clientIP": "1.2.3.5" }
                                ]
                            }]
                        }
                    }
                }),
            ))
        });
        let settings_mix = Settings {
            account: "acct".to_owned(),
            token: "tok".to_owned(),
            zones: vec![
                z1.to_owned(),
                z2.to_owned(),
                "33333333333333333333333333333333".to_owned(),
            ],
        };
        let client_mix =
            CloudflareClient::new("tok".to_owned(), api_mix.clone(), StdDuration::from_secs(5));
        let tiny_events = fetch_opts(10, 1, None);
        let res = Read::new(&client_mix, &settings_mix, window, &tiny_events)
            .run()
            .await;
        assert!(res.is_ok_and(|r| !r.complete
            && r.warnings
                .iter()
                .any(|w| w.contains("Stopped after reading 1"))));

        // Direct checks of Stop::Requests, Stop::Time, Stop::RateLimit without and with resume
        let parsed_zones = client_mix.zones("acct", 1).await.unwrap_or_default();
        if let Some(zone) = parsed_zones.into_iter().next() {
            let mut runner = Read::new(&client_empty, &settings, window, &opts);
            runner.refused.push(zone.clone());
            runner.say_refused();
            assert!(!runner.result.warnings.is_empty());

            let make_zr = |read_to: Option<DateTime<Utc>>| ZoneRead {
                context: normalizer::CloudflareZone {
                    tag: z1.to_owned(),
                    name: "z1.example".to_owned(),
                },
                zone: zone.clone(),
                fields: "rayName".to_owned(),
                page_size: 10,
                windows: VecDeque::from([window]),
                after: None,
                read_to,
            };
            assert!(runner.say_stopped(Stop::Requests, &[make_zr(None)]).is_ok());
            assert!(runner.say_stopped(Stop::Time, &[make_zr(None)]).is_ok());
            assert!(runner
                .say_stopped(
                    Stop::RateLimit(Some(StdDuration::from_secs(10))),
                    &[make_zr(None)]
                )
                .is_err());
            assert!(runner
                .say_stopped(
                    Stop::RateLimit(Some(StdDuration::from_secs(10))),
                    &[make_zr(Some(now))]
                )
                .is_ok());
        }
    }
}

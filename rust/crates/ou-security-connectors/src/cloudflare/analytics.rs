//! The firewall events of Cloudflare's GraphQL Analytics API: what a zone's plan allows of them,
//! a page of them, and how many there are.

use super::client::{CloudflareClient, Failure, FailureKind, ANALYTICS_STEP};
use crate::{iso, FetchWindow};
use ou_security::log_parsers::helpers::{read_number, read_string, read_string_array, read_value};
use ou_security::log_parsers::js::js_trim;
use ou_security::log_parsers::json::{JsObject, JsValue};
use serde_json::json;
use std::collections::VecDeque;
use std::time::Duration;

/// A query may name several zones; each counts towards its cost.
const ZONES_PER_QUERY: usize = 10;
/// What a plan whose settings say nothing allows.
const USUAL_MAX_PAGE_SIZE: usize = 10_000;
const USUAL_MAX_FIELDS: usize = 30;
/// A busy zone's page is kept small enough to read and to answer in time.
const MAX_PAGE_SIZE: usize = 2000;

/// What an event is made of, the most telling first: a plan may allow fewer fields a query, and
/// the first thirteen are the ones an event cannot do without.
const FIELDS: [&str; 27] = [
    "datetime",
    "rayName",
    "matchIndex",
    "action",
    "source",
    "ruleId",
    "clientIP",
    "clientRequestHTTPHost",
    "clientRequestHTTPMethodName",
    "clientRequestPath",
    "clientRequestQuery",
    "userAgent",
    "sampleInterval",
    "clientCountryName",
    "clientAsn",
    "description",
    "edgeResponseStatus",
    "originResponseStatus",
    "rulesetId",
    "clientRequestScheme",
    "clientASNDescription",
    "originatorRayName",
    "ref",
    "edgeColoName",
    "clientRequestHTTPProtocol",
    "wafAttackScoreClass",
    "botScore",
];

const SETTINGS_QUERY: &str = "query OneUptimeFirewallEventSettings($zoneTags: [string!]) {
  viewer {
    zones(filter: { zoneTag_in: $zoneTags }) {
      zoneTag
      settings {
        firewallEventsAdaptive {
          enabled
          maxDuration
          maxNumberOfFields
          maxPageSize
          notOlderThan
          availableFields
        }
      }
    }
  }
}";

const COUNT_QUERY: &str = "query OneUptimeFirewallEventCounts($zoneTags: [string!], $filter: ZoneFirewallEventsAdaptiveGroupsFilter_InputObject!) {
  viewer {
    zones(filter: { zoneTag_in: $zoneTags }) {
      zoneTag
      firewallEventsAdaptiveGroups(filter: $filter, limit: 1) {
        count
      }
    }
  }
}";

/// What a zone's plan allows of its firewall events. A limit that is not given is none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Allowed {
    /// Whether the plan has them at all.
    pub enabled: bool,
    /// The widest window of one query.
    pub max_window: Option<Duration>,
    /// How far back they are kept.
    pub kept_for: Option<Duration>,
    /// The largest page.
    pub max_page_size: Option<usize>,
    max_fields: Option<usize>,
    fields: Option<Vec<String>>,
}

impl Allowed {
    /// What is assumed of a zone Cloudflare said nothing about: the zone's query will tell.
    pub(super) fn unknown() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }

    fn read(dataset: Option<&JsObject>) -> Self {
        let Some(dataset) = dataset else {
            return Self::default();
        };
        let limit = |key: &str| {
            read_number(dataset, key)
                .filter(|limit| *limit > 0.0)
                .map(|limit| limit as u64)
        };
        let count = |key: &str| limit(key).and_then(|limit| usize::try_from(limit).ok());
        Self {
            enabled: dataset.get("enabled") == Some(&JsValue::Bool(true)),
            max_window: limit("maxDuration").map(Duration::from_secs),
            kept_for: limit("notOlderThan").map(Duration::from_secs),
            max_page_size: count("maxPageSize"),
            max_fields: count("maxNumberOfFields"),
            fields: matches!(dataset.get("availableFields"), Some(JsValue::Array(_)))
                .then(|| read_string_array(dataset, "availableFields")),
        }
    }

    /// The fields to ask for, as the query lists them.
    pub(super) fn fields(&self) -> String {
        FIELDS
            .iter()
            .filter(|field| {
                self.fields
                    .as_ref()
                    .is_none_or(|available| available.iter().any(|name| name == *field))
            })
            .take(self.max_fields.unwrap_or(USUAL_MAX_FIELDS))
            .copied()
            .collect::<Vec<_>>()
            .join("\n          ")
    }

    /// The page to ask for, of a fetch that reads at most `max_events`.
    pub(super) fn page_size(&self, max_events: usize) -> usize {
        MAX_PAGE_SIZE
            .min(self.max_page_size.unwrap_or(USUAL_MAX_PAGE_SIZE))
            .min(max_events)
            .max(1)
    }
}

/// What the plans of a connection's zones allow, and the zones the token may not read.
#[derive(Debug, Default)]
pub(super) struct AllowedReading {
    allowed: Vec<(String, Allowed)>,
    pub refused: Vec<String>,
}

impl AllowedReading {
    /// What `zone`'s plan allows.
    pub(super) fn of(&self, zone: &str) -> Allowed {
        self.allowed
            .iter()
            .find(|(tag, _)| tag == zone)
            .map_or_else(Allowed::unknown, |(_, allowed)| allowed.clone())
    }
}

/// The last row of a page: the next page is what comes after it, by when it happened, then by
/// its Ray ID, then by its place in the rules that acted on the request.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct EventKey {
    datetime: String,
    ray: String,
    match_index: f64,
}

impl EventKey {
    pub(super) fn of(row: &JsObject) -> Option<Self> {
        let text = |key: &str| js_trim(&read_string(row, key)).to_owned();
        let key = Self {
            datetime: text("datetime"),
            ray: text("rayName"),
            match_index: read_number(row, "matchIndex").map_or(0.0, |index| index.max(0.0)),
        };
        (!key.datetime.is_empty() && !key.ray.is_empty()).then_some(key)
    }
}

fn tag_of(zone: &JsObject) -> String {
    js_trim(&read_string(zone, "zoneTag")).to_owned()
}

fn times(window: FetchWindow) -> serde_json::Value {
    json!({ "datetime_geq": iso(window.start), "datetime_lt": iso(window.end) })
}

impl CloudflareClient {
    /// What each of `zones`' plans allows. The zones the token may not read are told apart: a
    /// query naming one of them fails whole, so the rest are asked for again without it.
    pub(super) async fn allowed(&self, zones: &[String]) -> Result<AllowedReading, Failure> {
        let mut reading = AllowedReading::default();
        let mut batches: VecDeque<Vec<String>> =
            zones.chunks(ZONES_PER_QUERY).map(<[_]>::to_vec).collect();
        while let Some(batch) = batches.pop_front() {
            let answered = match self
                .zones_of(SETTINGS_QUERY, &json!({ "zoneTags": batch }))
                .await
            {
                Ok(answered) => answered,
                Err(failure) if failure.kind != FailureKind::MissingPermission => {
                    return Err(failure)
                }
                Err(_) if batch.len() == 1 => {
                    reading.refused.extend(batch);
                    continue;
                }
                Err(failure) => {
                    let (refused, rest): (Vec<String>, Vec<String>) = batch
                        .into_iter()
                        .partition(|zone| failure.refused_zones.contains(zone));
                    if refused.is_empty() {
                        // It does not say which: each is asked for on its own.
                        for zone in rest.into_iter().rev() {
                            batches.push_front(vec![zone]);
                        }
                    } else {
                        reading.refused.extend(refused);
                        if !rest.is_empty() {
                            batches.push_front(rest);
                        }
                    }
                    continue;
                }
            };
            for zone in &answered {
                let dataset = read_value(zone, "settings.firewallEventsAdaptive");
                let allowed = Allowed::read(dataset.and_then(JsValue::as_object));
                reading.allowed.push((tag_of(zone), allowed));
            }
            // A zone it leaves out is one the token may not read.
            for zone in batch {
                if !answered.iter().any(|answer| tag_of(answer) == zone) {
                    reading.refused.push(zone);
                }
            }
        }
        Ok(reading)
    }

    /// A page of `zone`'s firewall events in `window`, oldest first, after the row `after`.
    pub(super) async fn events(
        &self,
        zone: &str,
        window: FetchWindow,
        fields: &str,
        page_size: usize,
        after: Option<&EventKey>,
    ) -> Result<Vec<JsObject>, Failure> {
        let query = format!(
            "query OneUptimeFirewallEvents($zoneTag: string!, $filter: ZoneFirewallEventsAdaptiveFilter_InputObject!, $limit: uint64!) {{
  viewer {{
    zones(filter: {{ zoneTag: $zoneTag }}) {{
      firewallEventsAdaptive(filter: $filter, limit: $limit, orderBy: [datetime_ASC, rayName_ASC, matchIndex_ASC]) {{
          {fields}
      }}
    }}
  }}
}}"
        );
        let mut filter = times(window);
        if let Some(after) = after {
            let index = after.match_index as u64;
            filter["OR"] = json!([
                { "datetime_gt": after.datetime },
                { "datetime": after.datetime, "rayName_gt": after.ray },
                { "datetime": after.datetime, "rayName": after.ray, "matchIndex_gt": index },
            ]);
        }
        let variables = json!({ "zoneTag": zone, "filter": filter, "limit": page_size });
        let answered = self.zones_of(&query, &variables).await?;
        let Some(answered) = answered.first() else {
            let said = format!(
                "{ANALYTICS_STEP} did not return zone {zone}; the token cannot read its analytics."
            );
            return Err(Failure {
                refused_zones: vec![zone.to_owned()],
                ..Failure::new(FailureKind::MissingPermission, said)
            });
        };
        match answered.get("firewallEventsAdaptive") {
            Some(JsValue::Array(rows)) => Ok(rows
                .iter()
                .filter_map(|row| row.as_object().cloned())
                .collect()),
            _ => Err(Failure::new(
                FailureKind::Other,
                format!("{ANALYTICS_STEP} returned an unrecognized response: zone {zone} came without its firewall events"),
            )),
        }
    }

    /// About how many firewall events `zones` had in `window`.
    pub(super) async fn count(
        &self,
        zones: &[String],
        window: FetchWindow,
    ) -> Result<u64, Failure> {
        let mut total = 0.0;
        for batch in zones.chunks(ZONES_PER_QUERY) {
            let variables = json!({ "zoneTags": batch, "filter": times(window) });
            for zone in self.zones_of(COUNT_QUERY, &variables).await? {
                if let Some(JsValue::Array(groups)) = zone.get("firewallEventsAdaptiveGroups") {
                    total += groups
                        .iter()
                        .filter_map(JsValue::as_object)
                        .filter_map(|group| read_number(group, "count"))
                        .filter(|count| *count >= 0.0)
                        .sum::<f64>();
                }
            }
        }
        Ok(total.round() as u64)
    }
}

//! Slow code in a service's profiles (Node's `ProfileHotspotDetector` and
//! `Utils/Profiles/ProfileInsight`): a function of the service's own code that takes a large
//! share of its time over the last hour, or whose share grew well beyond what it took in the
//! same hour the day before. The Profiles product's AI files it.
//!
//! - Once an hour (the lane's look), for the ten busiest profiled services: one read of the
//!   small profile table for which services were profiled, then each service's function list in
//!   both windows (own-code time, as the Profiler's "Your code" ranks it), then, for the few
//!   functions that pass the gates on the lists, the function's own reading - the one the
//!   Profiler's "Fix with AI" is decided on - which decides. No LLM.
//! - Never filed beyond what the Profiler's own Fix with AI would offer, held to more: the
//!   application's own code, in a profile of time (CPU, or wall time where a service has no CPU
//!   profile); at least 10% of the hour ("Hot"), or a growth of 5 points to at least 5% over the
//!   same hour the day before ("Grew"); at least 500 samples in the hour, 50 in the function and
//!   500 in the day before's hour.
//! - At most two findings a service. A finding is the service, the kind, the function and its
//!   file - never its line, which moves with every deploy.
//! - Read as OneUptime with the project pinned, as every detector; the services whose telemetry
//!   holds a company AI tool's private chats are left out, since an insight is read by people
//!   who may not read those.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ChParamType, QuerySettings, Statement};
use ou_db_pg::InteractionProps;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_telemetry::inventory::js::js_number_value;
use ou_telemetry::profile_frames::{frame_origin, FrameOrigin};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::exception_text::{join_lines, line, plain};
use super::{
    clickhouse_time, DetectorContext, InsightCandidate, InsightDetector, PROFILE_HOTSPOT,
    SEVERITY_HIGH, SEVERITY_MEDIUM,
};
use crate::code_fix::profile_evidence::{
    format_share, read_function, resolve_kind, share_of, with_commas, Neighbour, ProfileCategory,
    ProfileFunctionAsk, ProfileFunctionEvidence, ProfileKind, ProfileWindow,
};
use crate::code_fix::profile_fix::{profile_fix_reason, ProfileFixReason, ProfileHotspotEvidence};

/// The window each look reads: the last hour (`PROFILE_INSIGHT_WINDOW_MINUTES`).
pub const PROFILE_INSIGHT_WINDOW_MINUTES: i64 = 60;
/// What a "Grew" finding is compared with: the same hour, a day before.
pub const PROFILE_INSIGHT_BASELINE_OFFSET_HOURS: i64 = 24;
/// The least own-code share of the hour a function must take, in percent.
pub const PROFILE_INSIGHT_MIN_OWN_SHARE_PERCENT: f64 = 10.0;
/// The least growth of that share, in points.
pub const PROFILE_INSIGHT_MIN_GROWTH_POINTS: f64 = 5.0;
/// The least share it must have grown to.
pub const PROFILE_INSIGHT_MIN_GROWN_SHARE_PERCENT: f64 = 5.0;
/// The fewest samples of the hour.
pub const PROFILE_INSIGHT_MIN_WINDOW_SAMPLES: f64 = 500.0;
/// The fewest samples of the function.
pub const PROFILE_INSIGHT_MIN_FUNCTION_SAMPLES: f64 = 50.0;
/// The fewest samples of the hour it is compared with.
pub const PROFILE_INSIGHT_MIN_BASELINE_SAMPLES: f64 = 500.0;
/// A finding this large is High.
pub const PROFILE_INSIGHT_HIGH_SHARE_PERCENT: f64 = 25.0;
/// A growth this large is High.
pub const PROFILE_INSIGHT_HIGH_GROWTH_POINTS: f64 = 10.0;
/// The busiest services read on each look.
pub const PROFILE_INSIGHT_MAX_SERVICES_PER_SCAN: usize = 10;
/// The findings kept of each.
pub const PROFILE_INSIGHT_MAX_FINDINGS_PER_SERVICE: usize = 2;
/// The functions of a service's list read closely on each look.
pub const PROFILE_INSIGHT_CANDIDATES_PER_SERVICE: usize = 5;
/// What every such finding's fingerprint starts with.
pub const PROFILE_INSIGHT_FINGERPRINT_PREFIX: &str = "profile-hotspot";

/// The kinds of profile slow code is looked for in: time (`PROFILE_INSIGHT_CATEGORIES`).
const PROFILE_INSIGHT_CATEGORIES: [ProfileCategory; 2] =
    [ProfileCategory::Cpu, ProfileCategory::Wall];

/// The company AI tools whose conversations a connection imports (`isCompanyToolProvider`).
const COMPANY_TOOL_PROVIDERS: [&str; 2] = ["claude-enterprise", "microsoft-365-copilot"];

/// What a look reads of one function, as the gates read it (`ProfileInsightReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileInsightReading {
    /// The kind of profile.
    pub category: ProfileCategory,
    /// Whether it is the application's own code.
    pub is_own_code: bool,
    /// Its own-code share of the hour, 0 to 100.
    pub own_share: f64,
    /// Its share of the hour it is compared with.
    pub own_share_before: Option<f64>,
    /// Its samples.
    pub function_sample_count: f64,
    /// The hour's samples.
    pub window_sample_count: f64,
    /// The compared hour's samples.
    pub baseline_window_sample_count: Option<f64>,
}

impl ProfileInsightReading {
    fn hotspot(&self) -> ProfileHotspotEvidence {
        ProfileHotspotEvidence {
            category: Some(self.category),
            is_own_code: self.is_own_code,
            own_share: self.own_share,
            own_share_before: self.own_share_before,
            function_sample_count: self.function_sample_count,
            window_sample_count: self.window_sample_count,
        }
    }

    fn growth(&self) -> f64 {
        self.own_share - self.own_share_before.unwrap_or(0.0)
    }
}

/// Why the function is worth an insight, or none (`getProfileInsightReason`): growth first.
pub fn insight_reason(reading: &ProfileInsightReading) -> Option<ProfileFixReason> {
    // Never file what the Profiler's own Fix with AI would not offer.
    profile_fix_reason(&reading.hotspot())?;
    if !PROFILE_INSIGHT_CATEGORIES.contains(&reading.category)
        || reading.function_sample_count < PROFILE_INSIGHT_MIN_FUNCTION_SAMPLES
        || reading.window_sample_count < PROFILE_INSIGHT_MIN_WINDOW_SAMPLES
    {
        return None;
    }
    let grew = match (
        reading.own_share_before,
        reading.baseline_window_sample_count,
    ) {
        (Some(before), Some(baseline)) => {
            before.is_finite()
                && baseline.is_finite()
                && baseline >= PROFILE_INSIGHT_MIN_BASELINE_SAMPLES
                && reading.own_share >= PROFILE_INSIGHT_MIN_GROWN_SHARE_PERCENT
                && reading.own_share - before >= PROFILE_INSIGHT_MIN_GROWTH_POINTS
        }
        _ => false,
    };
    if grew {
        return Some(ProfileFixReason::Grew);
    }
    (reading.own_share >= PROFILE_INSIGHT_MIN_OWN_SHARE_PERCENT).then_some(ProfileFixReason::Hot)
}

/// `getProfileInsightSeverity`.
pub fn insight_severity(reading: &ProfileInsightReading, reason: ProfileFixReason) -> &'static str {
    let growth = reading
        .own_share_before
        .filter(|before| before.is_finite())
        .map_or(0.0, |before| reading.own_share - before);
    if reading.own_share >= PROFILE_INSIGHT_HIGH_SHARE_PERCENT
        || (reason == ProfileFixReason::Grew && growth >= PROFILE_INSIGHT_HIGH_GROWTH_POINTS)
    {
        SEVERITY_HIGH
    } else {
        SEVERITY_MEDIUM
    }
}

/// The finding's identity: service, kind, function and file (`getProfileInsightFingerprint`).
pub fn insight_fingerprint(
    service_id: &str,
    category: ProfileCategory,
    function_name: &str,
    file_name: &str,
) -> String {
    [
        PROFILE_INSIGHT_FINGERPRINT_PREFIX,
        &service_id.trim().to_lowercase(),
        category.as_str(),
        function_name,
        file_name,
    ]
    .join(":")
}

/// The hour a look reads, and the same hour the day before (`getProfileInsightWindows`).
pub fn insight_windows(now: DateTime<Utc>) -> (ProfileWindow, ProfileWindow) {
    let start = now - ChronoDuration::minutes(PROFILE_INSIGHT_WINDOW_MINUTES);
    let offset = ChronoDuration::hours(PROFILE_INSIGHT_BASELINE_OFFSET_HOURS);
    (
        ProfileWindow { start, end: now },
        ProfileWindow {
            start: start - offset,
            end: now - offset,
        },
    )
}

/// The insight's title, in the Profiler's own words (`getProfileInsightTitle`): "JSON.parse
/// takes 42% of the CPU time in checkout".
pub fn insight_title(
    function_name: &str,
    service_name: &str,
    category: ProfileCategory,
    reason: ProfileFixReason,
    own_share: f64,
    own_share_before: Option<f64>,
) -> String {
    let noun = category.noun();
    let place = if service_name.is_empty() {
        String::new()
    } else {
        format!(" in {service_name}")
    };
    let name = if function_name.is_empty() {
        "A function"
    } else {
        function_name
    };
    match own_share_before.filter(|before| reason == ProfileFixReason::Grew && before.is_finite()) {
        Some(before) => format!(
            "{name} grew to {} of the {noun}{place}, from {}",
            format_share(own_share),
            format_share(before)
        ),
        None => format!(
            "{name} takes {} of the {noun}{place}",
            format_share(own_share)
        ),
    }
}

/// A function next to the one found, as the evidence keeps it (`ProfileInsightNeighbourEvidence`).
#[derive(Debug, Clone, PartialEq)]
pub struct NeighbourEvidence {
    /// Its name.
    pub function_name: String,
    /// Its file.
    pub file_name: String,
    /// The share of the hour through it.
    pub share: f64,
}

/// A finding's evidence, kept under `profile` (`ProfileInsightEvidence`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileEvidence {
    /// The service.
    pub service_id: String,
    /// The function.
    pub function_name: String,
    /// Its file.
    pub file_name: String,
    /// Its hottest line.
    pub line_number: f64,
    /// The kind read, as asked for.
    pub profile_type: String,
    /// The kind of profile.
    pub category: ProfileCategory,
    /// Why it was filed.
    pub reason: ProfileFixReason,
    /// The gates' reading.
    pub reading: ProfileInsightReading,
    /// The hour read.
    pub window: ProfileWindow,
    /// The hour it is compared with, when it was.
    pub baseline: Option<ProfileWindow>,
    /// Its heaviest callers.
    pub callers: Vec<NeighbourEvidence>,
    /// What it spends its time calling.
    pub callees: Vec<NeighbourEvidence>,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl ProfileEvidence {
    /// As the insight keeps it.
    pub fn to_json(&self) -> Value {
        let neighbours = |list: &[NeighbourEvidence]| -> Value {
            Value::Array(
                list.iter()
                    .map(|neighbour| {
                        json!({
                            "functionName": neighbour.function_name,
                            "fileName": neighbour.file_name,
                            "share": js_number_value(neighbour.share),
                        })
                    })
                    .collect(),
            )
        };
        let mut profile = Map::from_iter([
            ("serviceId".to_string(), json!(self.service_id)),
            ("functionName".to_string(), json!(self.function_name)),
            ("fileName".to_string(), json!(self.file_name)),
            ("lineNumber".to_string(), js_number_value(self.line_number)),
            ("profileType".to_string(), json!(self.profile_type)),
            ("category".to_string(), json!(self.category.as_str())),
            ("reason".to_string(), json!(self.reason.as_str())),
            (
                "ownShare".to_string(),
                js_number_value(self.reading.own_share),
            ),
            (
                "functionSampleCount".to_string(),
                js_number_value(self.reading.function_sample_count),
            ),
            (
                "windowSampleCount".to_string(),
                js_number_value(self.reading.window_sample_count),
            ),
            ("windowStartTime".to_string(), json!(iso(self.window.start))),
            ("windowEndTime".to_string(), json!(iso(self.window.end))),
            ("callers".to_string(), neighbours(&self.callers)),
            ("callees".to_string(), neighbours(&self.callees)),
        ]);
        if let (Some(before), Some(baseline)) = (self.reading.own_share_before, self.baseline) {
            profile.insert("ownShareBefore".to_string(), js_number_value(before));
            profile.insert("baselineStartTime".to_string(), json!(iso(baseline.start)));
            profile.insert("baselineEndTime".to_string(), json!(iso(baseline.end)));
        }
        Value::Object(profile)
    }

    /// The evidence as a person reads it on the insight, real numbers only, every name written
    /// into Markdown escaped (`buildDetail`).
    pub fn detail(&self, service_name: &str) -> String {
        let noun = self.category.noun();
        let place = if self.file_name.is_empty() {
            String::new()
        } else if self.line_number > 0.0 {
            format!("{}:{}", self.file_name, self.line_number)
        } else {
            self.file_name.clone()
        };
        let share = format_share(self.reading.own_share);
        let samples = with_commas(self.reading.function_sample_count);
        let window_samples = with_commas(self.reading.window_sample_count);
        let mut lines: Vec<MarkdownText> = vec![
            line(&["**Slow code in ", "**"], &[service_name]),
            plain(""),
            if place.is_empty() {
                line(&["- Function: `", "`"], &[&self.function_name])
            } else {
                line(
                    &["- Function: `", "` in `", "`"],
                    &[&self.function_name, &place],
                )
            },
            line(
                &[
                    "- Takes ",
                    " of the service's ",
                    " over the hour, with the library and runtime code it calls (",
                    " of ",
                    " samples)",
                ],
                &[&share, noun, &samples, &window_samples],
            ),
        ];
        if let Some(before) = self.reading.own_share_before {
            let before = format_share(before);
            lines.push(line(
                &["- At the same time the day before: ", ""],
                &[&before],
            ));
        }
        let joined = |items: Vec<MarkdownText>| -> MarkdownText {
            let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
            FeedMarkdown::join(&args, ", ")
        };
        if !self.callees.is_empty() {
            let calls = joined(
                self.callees
                    .iter()
                    .map(|callee| {
                        let share = format_share(callee.share);
                        line(&["`", "` (", ")"], &[&callee.function_name, &share])
                    })
                    .collect(),
            );
            lines.push(FeedMarkdown::template(
                &["- Spends its time calling: ", ""],
                &[MarkdownArg::Markdown(&calls)],
            ));
        }
        if !self.callers.is_empty() {
            let from = joined(
                self.callers
                    .iter()
                    .map(|caller| line(&["`", "`"], &[&caller.function_name]))
                    .collect(),
            );
            lines.push(FeedMarkdown::template(
                &["- Called from: ", ""],
                &[MarkdownArg::Markdown(&from)],
            ));
        }
        join_lines(&lines)
    }
}

/// One service's profiles in the hour (`ServiceActivityItem`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceActivity {
    /// The resource the profiles belong to.
    pub primary_entity_id: String,
    /// Its kind; `""` or `OpenTelemetry` for a service.
    pub primary_entity_type: String,
    /// Its samples.
    pub sample_count: f64,
}

/// The services to read, busiest first (`pickServices`): services - not hosts or clusters,
/// whose eBPF profiles hold every process on them - with enough samples, not a company AI
/// tool's.
pub fn pick_services(activity: &[ServiceActivity], excluded: &HashSet<String>) -> Vec<String> {
    let mut picked: Vec<&ServiceActivity> = activity
        .iter()
        .filter(|item| {
            !item.primary_entity_id.is_empty()
                && (item.primary_entity_type.is_empty()
                    || item.primary_entity_type == "OpenTelemetry")
                && item.sample_count >= PROFILE_INSIGHT_MIN_WINDOW_SAMPLES
                && !excluded.contains(&item.primary_entity_id.to_lowercase())
        })
        .collect();
    picked.sort_by(|a, b| {
        b.sample_count
            .total_cmp(&a.sample_count)
            .then_with(|| a.primary_entity_id.cmp(&b.primary_entity_id))
    });
    picked
        .into_iter()
        .take(PROFILE_INSIGHT_MAX_SERVICES_PER_SCAN)
        .map(|item| item.primary_entity_id.to_lowercase())
        .collect()
}

/// One function of a window's function list (`FunctionListItem`).
#[derive(Debug, Clone, PartialEq)]
pub struct ListedFunction {
    /// Its name.
    pub function_name: String,
    /// Its file.
    pub file_name: String,
    /// Its frame type.
    pub frame_type: String,
    /// Its own-code time.
    pub own_value: f64,
    /// Its samples.
    pub sample_count: f64,
}

/// A window's function list (`FunctionListResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FunctionList {
    /// The functions.
    pub functions: Vec<ListedFunction>,
    /// All of the window's time.
    pub window_total: f64,
    /// All of the window's samples.
    pub window_sample_count: f64,
}

impl FunctionList {
    fn of(answer: &Value) -> Self {
        let number = |value: Option<&Value>| match value {
            Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
            Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        };
        let text = |row: &Map<String, Value>, key: &str| {
            row.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Self {
            functions: answer
                .get("functions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .map(|row| ListedFunction {
                    function_name: text(row, "functionName"),
                    file_name: text(row, "fileName"),
                    frame_type: text(row, "frameType"),
                    own_value: number(row.get("ownValue")),
                    sample_count: number(row.get("sampleCount")),
                })
                .collect(),
            window_total: number(answer.get("windowTotal")),
            window_sample_count: number(answer.get("windowSampleCount")),
        }
    }
}

/// A function as the gates read it from the two lists (`ProfileHotspotListReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct ListReading {
    /// The function.
    pub item: ListedFunction,
    /// What the gates read.
    pub reading: ProfileInsightReading,
    /// Why it passed.
    pub reason: ProfileFixReason,
}

fn function_key(function_name: &str, file_name: &str) -> String {
    format!("{function_name}\u{0}{file_name}")
}

/// The functions worth reading closely, from the two windows' lists (`pickCandidates`): the
/// application's own functions whose list figures pass the gates, growth first, then by share.
pub fn pick_candidates(
    category: ProfileCategory,
    recent: &FunctionList,
    baseline: Option<&FunctionList>,
) -> Vec<ListReading> {
    let before: HashMap<String, &ListedFunction> = baseline
        .map(|list| {
            list.functions
                .iter()
                .map(|item| (function_key(&item.function_name, &item.file_name), item))
                .collect()
        })
        .unwrap_or_default();
    let mut readings: Vec<ListReading> = recent
        .functions
        .iter()
        .filter(|item| {
            frame_origin(&item.file_name, &item.function_name, &item.frame_type) == FrameOrigin::Own
                && item.own_value > 0.0
        })
        .filter_map(|item| {
            let (own_share_before, baseline_window_sample_count) = match baseline {
                Some(list) => (
                    Some(
                        before
                            .get(&function_key(&item.function_name, &item.file_name))
                            .map_or(0.0, |previous| {
                                share_of(previous.own_value, list.window_total)
                            }),
                    ),
                    Some(list.window_sample_count),
                ),
                None => (None, None),
            };
            let reading = ProfileInsightReading {
                category,
                is_own_code: true,
                own_share: share_of(item.own_value, recent.window_total),
                own_share_before,
                function_sample_count: item.sample_count,
                window_sample_count: recent.window_sample_count,
                baseline_window_sample_count,
            };
            insight_reason(&reading).map(|reason| ListReading {
                item: item.clone(),
                reading,
                reason,
            })
        })
        .collect();
    readings.sort_by(|a, b| {
        if a.reason != b.reason {
            return if a.reason == ProfileFixReason::Grew {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        let by_weight = if a.reason == ProfileFixReason::Grew {
            b.reading.growth().total_cmp(&a.reading.growth())
        } else {
            b.reading.own_share.total_cmp(&a.reading.own_share)
        };
        by_weight.then_with(|| {
            function_key(&a.item.function_name, &a.item.file_name)
                .cmp(&function_key(&b.item.function_name, &b.item.file_name))
        })
    });
    readings.truncate(PROFILE_INSIGHT_CANDIDATES_PER_SERVICE);
    readings
}

/// What the function's own reading says, as the gates read it (`toReading`).
fn to_reading(
    evidence: &ProfileFunctionEvidence,
    category: ProfileCategory,
) -> ProfileInsightReading {
    ProfileInsightReading {
        category,
        is_own_code: evidence.origin == FrameOrigin::Own,
        own_share: evidence.own_share,
        own_share_before: evidence.before.as_ref().map(|before| before.own_share),
        function_sample_count: evidence.sample_count,
        window_sample_count: evidence.window_sample_count,
        baseline_window_sample_count: evidence
            .before
            .as_ref()
            .map(|before| before.window_sample_count),
    }
}

fn neighbours(list: Vec<Neighbour>, window_total: f64) -> Vec<NeighbourEvidence> {
    list.into_iter()
        .map(|neighbour| NeighbourEvidence {
            share: share_of(neighbour.value, window_total),
            function_name: neighbour.function_name,
            file_name: neighbour.file_name,
        })
        .collect()
}

/// A finding the function's own reading confirmed: the reading, what the gates read of it and
/// why it passed.
#[derive(Debug, Clone)]
pub struct Confirmed<'a> {
    /// The function's own reading.
    pub evidence: &'a ProfileFunctionEvidence,
    /// What the gates read of it.
    pub reading: ProfileInsightReading,
    /// Why it passed.
    pub reason: ProfileFixReason,
}

/// The insight a confirmed finding becomes (`buildCandidate`).
pub fn build_candidate(
    service_id: Uuid,
    service_name: &str,
    kind: &ProfileKind,
    category: ProfileCategory,
    confirmed: Confirmed<'_>,
    baseline: ProfileWindow,
) -> InsightCandidate {
    let Confirmed {
        evidence,
        reading,
        reason,
    } = confirmed;
    let window_total = evidence.window_total();
    let profile = ProfileEvidence {
        service_id: service_id.to_string(),
        function_name: evidence.function_name.clone(),
        file_name: evidence.file_name.clone(),
        line_number: evidence.line_number,
        profile_type: kind.selection.clone(),
        category,
        reason,
        baseline: reading.own_share_before.map(|_| baseline),
        reading,
        window: evidence.window,
        callers: neighbours(evidence.top_callers(5), window_total),
        callees: neighbours(evidence.top_callees(5), window_total),
    };
    InsightCandidate {
        insight_type: PROFILE_HOTSPOT,
        fingerprint: insight_fingerprint(
            &service_id.to_string(),
            category,
            &profile.function_name,
            &profile.file_name,
        ),
        title: insight_title(
            &profile.function_name,
            service_name,
            category,
            reason,
            profile.reading.own_share,
            profile.reading.own_share_before,
        ),
        detail_markdown: profile.detail(service_name),
        severity: insight_severity(&profile.reading, reason),
        evidence: json!({ "profile": profile.to_json() }),
        service_name: Some(service_name.to_string()),
        telemetry_service_id: Some(service_id),
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
}

/// The detector (Node's `ProfileHotspotDetector`), run on the Profiles lane's hourly look.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProfileHotspotDetector;

/// The services of the project whose company AI tool's conversations only owners and admins
/// read (`LlmConversationPrivacy.getRestrictedServiceIds`): a deleted connection's too.
async fn restricted_services(ctx: &DetectorContext<'_>) -> Result<HashSet<String>, String> {
    let rows = sqlx::query(
        r#"SELECT "serviceId", "provider", "conversationReaders"
             FROM "LlmObservabilityConnection"
            WHERE "projectId" = $1 AND "serviceId" IS NOT NULL"#,
    )
    .bind(ctx.project_id)
    .fetch_all(ctx.pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut restricted = HashSet::new();
    for row in &rows {
        let service: Option<Uuid> = row
            .try_get("serviceId")
            .map_err(|error| error.to_string())?;
        let provider: Option<String> =
            row.try_get("provider").map_err(|error| error.to_string())?;
        let readers: Option<String> = row
            .try_get("conversationReaders")
            .map_err(|error| error.to_string())?;
        if let Some(service) = service {
            let is_tool = provider
                .as_deref()
                .is_some_and(|provider| COMPANY_TOOL_PROVIDERS.contains(&provider));
            if is_tool && readers.as_deref() != Some("everyone") {
                restricted.insert(service.to_string());
            }
        }
    }
    Ok(restricted)
}

/// The project's profiled resources in the hour, busiest first (`getServiceActivity`).
async fn service_activity(
    ctx: &DetectorContext<'_>,
    window: ProfileWindow,
    excluded: &HashSet<String>,
) -> Result<Vec<ServiceActivity>, String> {
    let Some(clickhouse) = ctx.clickhouse else {
        return Ok(Vec::new());
    };
    // The resource is selected as entityId and entityType, never under the columns' own names:
    // the service filter would read the alias in place of the column.
    let mut statement = Statement::new();
    statement.push_sql(
        "SELECT toString(primaryEntityId) AS entityId, toString(primaryEntityType) AS entityType, \
         toFloat64(sum(sampleCount)) AS totalSampleCount FROM ProfileItemV3 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, ctx.project_id.to_string());
    statement.push_sql(" AND startTime >= ");
    statement.push_param(ChParamType::DateTime, clickhouse_time(window.start));
    statement.push_sql(" AND startTime <= ");
    statement.push_param(ChParamType::DateTime, clickhouse_time(window.end));
    statement.push_sql(" AND retentionDate >= now()");
    if !excluded.is_empty() {
        let mut ids: Vec<String> = excluded.iter().cloned().collect();
        ids.sort();
        statement.push_sql(" AND primaryEntityId NOT IN ");
        statement.push_text_array_param(&ids, ou_db_ch::ParamOptions::plain());
    }
    statement.push_sql(" GROUP BY entityId, entityType ORDER BY totalSampleCount DESC LIMIT 10000");
    let rows = clickhouse
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())?;
    let number = |value: Option<&Value>| match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    };
    let mut by_entity: Vec<ServiceActivity> = Vec::new();
    for row in &rows {
        let id = row
            .get("entityId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            continue;
        }
        let entity_type = row
            .get("entityType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let samples = number(row.get("totalSampleCount"));
        match by_entity
            .iter_mut()
            .find(|item| item.primary_entity_id == id)
        {
            Some(item) => {
                item.sample_count += samples;
                if item.primary_entity_type.is_empty() {
                    item.primary_entity_type = entity_type;
                }
            }
            None => by_entity.push(ServiceActivity {
                primary_entity_id: id,
                primary_entity_type: entity_type,
                sample_count: samples,
            }),
        }
    }
    by_entity.sort_by(|a, b| b.sample_count.total_cmp(&a.sample_count));
    Ok(by_entity)
}

#[async_trait]
impl InsightDetector for ProfileHotspotDetector {
    fn insight_type(&self) -> &'static str {
        PROFILE_HOTSPOT
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(telemetry) = ctx.telemetry else {
            return Ok(Vec::new());
        };
        let (window, baseline) = insight_windows(ctx.now);
        let excluded = restricted_services(ctx).await?;
        let activity = service_activity(ctx, window, &excluded).await?;
        let service_ids = pick_services(&activity, &excluded);
        if service_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = service_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        // Only ids that are the project's services: a host's id is none.
        let names: HashMap<Uuid, String> = sqlx::query(
            r#"SELECT "_id", "name" FROM "Service"
                WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(ctx.project_id)
        .bind(&ids)
        .fetch_all(ctx.pool)
        .await
        .map_err(|error| error.to_string())?
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let name: Option<String> = row.try_get("name").ok()?;
            Some((id, name.unwrap_or_default()))
        })
        .collect();
        let props = InteractionProps::root();
        let mut candidates = Vec::new();
        for service_id in ids {
            let Some(name) = names.get(&service_id) else {
                continue;
            };
            let service_name = if name.is_empty() {
                "this service"
            } else {
                name.as_str()
            };
            match detect_in_service(
                telemetry,
                &props,
                ctx.project_id,
                service_id,
                service_name,
                window,
                baseline,
            )
            .await
            {
                Ok(found) => candidates.extend(found),
                Err(error) => tracing::error!(
                    project_id = %ctx.project_id,
                    service_id = %service_id,
                    error = %error,
                    "ProfileHotspotDetector: a service could not be read; continuing with the others"
                ),
            }
        }
        Ok(candidates)
    }
}

fn scope(service_id: Uuid, window: ProfileWindow) -> Map<String, Value> {
    Map::from_iter([
        ("serviceIds".to_string(), json!([service_id.to_string()])),
        ("startTime".to_string(), json!(iso(window.start))),
        ("endTime".to_string(), json!(iso(window.end))),
    ])
}

async fn detect_in_service(
    telemetry: &dyn crate::code_task::telemetry::TelemetryReads,
    props: &InteractionProps,
    project_id: Uuid,
    service_id: Uuid,
    service_name: &str,
    window: ProfileWindow,
    baseline: ProfileWindow,
) -> Result<Vec<InsightCandidate>, String> {
    let failed = |error: ou_db_pg::DbError| error.to_string();
    // CPU time, or the first kind the service has (wall time, say).
    let types = telemetry
        .profile_types(props, project_id, &Value::Object(scope(service_id, window)))
        .await
        .map_err(failed)?;
    let activity: Vec<Map<String, Value>> = types
        .get("profileTypes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .cloned()
        .collect();
    let Some(kind) = resolve_kind(&activity, None) else {
        return Ok(Vec::new());
    };
    let Some(category) = kind
        .category
        .filter(|category| PROFILE_INSIGHT_CATEGORIES.contains(category))
    else {
        return Ok(Vec::new());
    };
    let list_of = |window: ProfileWindow, limit: u64| {
        let mut body = scope(service_id, window);
        body.insert("profileTypes".to_string(), json!(kind.types));
        body.insert("limit".to_string(), json!(limit));
        body.insert("sortBy".to_string(), json!("ownValue"));
        Value::Object(body)
    };
    let recent = FunctionList::of(
        &telemetry
            .function_list(props, project_id, &list_of(window, 50))
            .await
            .map_err(failed)?,
    );
    let before = FunctionList::of(
        &telemetry
            .function_list(props, project_id, &list_of(baseline, 200))
            .await
            .map_err(failed)?,
    );
    let has_baseline = before.window_sample_count > 0.0;
    let listed = pick_candidates(category, &recent, has_baseline.then_some(&before));
    let mut found = Vec::new();
    for candidate in listed {
        if found.len() >= PROFILE_INSIGHT_MAX_FINDINGS_PER_SERVICE {
            break;
        }
        // The function's own reading decides, the one the Profiler's Fix with AI is decided
        // on: never file what it would not offer.
        let ask = ProfileFunctionAsk {
            service_id,
            function_name: &candidate.item.function_name,
            file_name: Some(&candidate.item.file_name),
            profile_type: Some(&kind.selection),
            window,
            before_window: has_baseline.then_some(baseline),
        };
        let Some(evidence) = read_function(telemetry, props, project_id, &ask)
            .await
            .map_err(failed)?
        else {
            continue;
        };
        let reading = to_reading(&evidence, category);
        let Some(reason) = insight_reason(&reading) else {
            continue;
        };
        found.push(build_candidate(
            service_id,
            service_name,
            &kind,
            category,
            Confirmed {
                evidence: &evidence,
                reading,
                reason,
            },
            baseline,
        ));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
    use ou_db_pg::DbError;

    fn reading(own_share: f64, before: Option<f64>) -> ProfileInsightReading {
        ProfileInsightReading {
            category: ProfileCategory::Cpu,
            is_own_code: true,
            own_share,
            own_share_before: before,
            function_sample_count: 300.0,
            window_sample_count: 1000.0,
            baseline_window_sample_count: before.map(|_| 1000.0),
        }
    }

    #[test]
    fn the_gates_ask_more_than_the_profilers_own_fix_offer() {
        assert_eq!(
            insight_reason(&reading(12.0, None)),
            Some(ProfileFixReason::Hot)
        );
        // The Profiler would offer a fix from 5%; an insight waits for 10%.
        assert_eq!(insight_reason(&reading(8.0, None)), None);
        assert_eq!(
            insight_reason(&reading(11.0, Some(4.0))),
            Some(ProfileFixReason::Grew)
        );
        // Grown by under 5 points is no growth, and stays Hot only from 10%.
        assert_eq!(
            insight_reason(&reading(12.0, Some(8.0))),
            Some(ProfileFixReason::Hot)
        );
        let mut thin = reading(40.0, None);
        thin.window_sample_count = 499.0;
        assert_eq!(insight_reason(&thin), None);
        let mut memory = reading(40.0, None);
        memory.category = ProfileCategory::Memory;
        assert_eq!(insight_reason(&memory), None);
        let mut library = reading(40.0, None);
        library.is_own_code = false;
        assert_eq!(insight_reason(&library), None);

        assert_eq!(
            insight_severity(&reading(25.0, None), ProfileFixReason::Hot),
            "High"
        );
        assert_eq!(
            insight_severity(&reading(24.0, None), ProfileFixReason::Hot),
            "Medium"
        );
        assert_eq!(
            insight_severity(&reading(14.0, Some(4.0)), ProfileFixReason::Grew),
            "High"
        );
        assert_eq!(
            insight_fingerprint(" ABC ", ProfileCategory::Wall, "Parse", "src/a.ts"),
            "profile-hotspot:abc:wall:Parse:src/a.ts"
        );
        assert_eq!(
            insight_title(
                "JSON.parse",
                "checkout",
                ProfileCategory::Cpu,
                ProfileFixReason::Hot,
                42.4,
                None
            ),
            "JSON.parse takes 42% of the CPU time in checkout"
        );
        assert_eq!(
            insight_title(
                "",
                "",
                ProfileCategory::Wall,
                ProfileFixReason::Grew,
                9.26,
                Some(2.0)
            ),
            "A function grew to 9.3% of the wall time, from 2.0%"
        );
    }

    fn activity(id: &str, kind: &str, samples: f64) -> ServiceActivity {
        ServiceActivity {
            primary_entity_id: id.to_string(),
            primary_entity_type: kind.to_string(),
            sample_count: samples,
        }
    }

    #[test]
    fn the_busiest_services_are_read_not_hosts_nor_private_ones() {
        let excluded = HashSet::from(["private".to_string()]);
        let picked = pick_services(
            &[
                activity("B", "", 900.0),
                activity("a", "OpenTelemetry", 900.0),
                activity("host", "Host", 9000.0),
                activity("private", "", 9000.0),
                activity("quiet", "", 499.0),
            ],
            &excluded,
        );
        assert_eq!(picked, vec!["b".to_string(), "a".to_string()]);
    }

    fn listed(name: &str, file: &str, own: f64, samples: f64) -> ListedFunction {
        ListedFunction {
            function_name: name.to_string(),
            file_name: file.to_string(),
            frame_type: String::new(),
            own_value: own,
            sample_count: samples,
        }
    }

    #[test]
    fn growth_comes_first_then_the_largest_share() {
        let recent = FunctionList {
            functions: vec![
                listed("hot", "src/hot.ts", 40.0, 400.0),
                listed("grew", "src/grew.ts", 20.0, 200.0),
                listed("JSON.parse", "node:internal/json", 90.0, 900.0),
                listed("small", "src/small.ts", 2.0, 20.0),
            ],
            window_total: 100.0,
            window_sample_count: 1000.0,
        };
        let baseline = FunctionList {
            functions: vec![
                listed("hot", "src/hot.ts", 38.0, 380.0),
                listed("grew", "src/grew.ts", 5.0, 50.0),
            ],
            window_total: 100.0,
            window_sample_count: 1000.0,
        };
        let picked: Vec<(String, ProfileFixReason)> =
            pick_candidates(ProfileCategory::Cpu, &recent, Some(&baseline))
                .into_iter()
                .map(|candidate| (candidate.item.function_name, candidate.reason))
                .collect();
        assert_eq!(
            picked,
            vec![
                ("grew".to_string(), ProfileFixReason::Grew),
                ("hot".to_string(), ProfileFixReason::Hot),
            ]
        );
        // Without the day before, nothing grew.
        let alone: Vec<String> = pick_candidates(ProfileCategory::Cpu, &recent, None)
            .into_iter()
            .map(|candidate| candidate.item.function_name)
            .collect();
        assert_eq!(alone, vec!["hot".to_string(), "grew".to_string()]);
    }

    const RECENT_START: &str = "2026-12-18T09:00:00.000Z";

    /// A checkout service whose own `parseOrder` takes 30% of the hour, 5% the day before.
    #[derive(Debug)]
    struct Profiler;

    #[async_trait]
    impl TelemetryReads for Profiler {
        async fn trace_spans(
            &self,
            _props: &InteractionProps,
            _project_id: Uuid,
            _trace_id: &str,
            _limit: u32,
        ) -> Result<Vec<TraceSpan>, DbError> {
            Ok(Vec::new())
        }

        async fn log_lines(
            &self,
            _props: &InteractionProps,
            _project_id: Uuid,
            _search: &LogSearch,
        ) -> Result<Vec<LogLine>, DbError> {
            Ok(Vec::new())
        }

        async fn profile_types(
            &self,
            _props: &InteractionProps,
            _project_id: Uuid,
            _body: &Value,
        ) -> Result<Value, DbError> {
            Ok(json!({ "profileTypes": [
                { "profileType": "cpu", "unit": "nanoseconds", "sampleCount": "4000", "profileCount": 40 }
            ] }))
        }

        async fn function_list(
            &self,
            _props: &InteractionProps,
            _project_id: Uuid,
            body: &Value,
        ) -> Result<Value, DbError> {
            assert_eq!(body["sortBy"], json!("ownValue"));
            Ok(if body["startTime"] == json!(RECENT_START) {
                assert_eq!(body["limit"], json!(50));
                json!({ "functions": [
                    { "functionName": "parseOrder", "fileName": "src/orders.ts", "frameType": "", "ownValue": 30_000_000, "sampleCount": 300 },
                    { "functionName": "JSON.parse", "fileName": "node:internal/json", "frameType": "", "ownValue": 20_000_000, "sampleCount": 200 }
                ], "windowTotal": 100_000_000, "windowSampleCount": 1000 })
            } else {
                assert_eq!(body["limit"], json!(200));
                json!({ "functions": [
                    { "functionName": "parseOrder", "fileName": "src/orders.ts", "frameType": "", "ownValue": 5_000_000, "sampleCount": 50 }
                ], "windowTotal": 100_000_000, "windowSampleCount": 1000 })
            })
        }

        async fn function_focus(
            &self,
            _props: &InteractionProps,
            _project_id: Uuid,
            body: &Value,
        ) -> Result<Value, DbError> {
            let recent = body["startTime"] == json!(RECENT_START);
            let (self_value, total, samples) = if recent {
                (10_000_000, 30_000_000, 300)
            } else {
                (5_000_000, 5_000_000, 50)
            };
            let children = if recent {
                json!([{ "functionName": "JSON.parse", "fileName": "node:internal/json", "selfValue": 20_000_000, "totalValue": 20_000_000, "children": [] }])
            } else {
                json!([])
            };
            Ok(json!({
                "functionName": "parseOrder", "fileName": "src/orders.ts", "lineNumber": 42,
                "selfValue": self_value, "totalValue": total, "sampleCount": samples,
                "windowTotal": 100_000_000, "windowSampleCount": 1000, "truncated": false,
                "callees": { "functionName": "parseOrder", "fileName": "src/orders.ts", "selfValue": self_value, "totalValue": total, "children": children },
                "callers": { "children": [
                    { "functionName": "handleOrder", "fileName": "src/routes.ts", "selfValue": 0, "totalValue": total, "children": [] }
                ] }
            }))
        }
    }

    #[tokio::test]
    async fn slow_code_that_grew_is_filed_with_its_neighbours() -> Result<(), String> {
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .map_err(|error| error.to_string())?;
        let (window, baseline) = insight_windows(now);
        let service = Uuid::from_u128(0xabc);
        let found = detect_in_service(
            &Profiler,
            &InteractionProps::root(),
            Uuid::from_u128(1),
            service,
            "checkout",
            window,
            baseline,
        )
        .await?;
        assert_eq!(found.len(), 1);
        let candidate = &found[0];
        assert_eq!(candidate.insight_type, "ProfileHotspot");
        assert_eq!(
            candidate.fingerprint,
            format!("profile-hotspot:{service}:cpu:parseOrder:src/orders.ts")
        );
        assert_eq!(
            candidate.title,
            "parseOrder grew to 30% of the CPU time in checkout, from 5.0%"
        );
        assert_eq!(candidate.severity, "High");
        assert_eq!(candidate.telemetry_service_id, Some(service));
        assert_eq!(
            candidate.detail_markdown,
            [
                "**Slow code in checkout**",
                "",
                "- Function: `parseOrder` in `src/orders.ts:42`",
                "- Takes 30% of the service's CPU time over the hour, with the library and runtime code it calls (300 of 1,000 samples)",
                "- At the same time the day before: 5.0%",
                "- Spends its time calling: `JSON.parse` (20%)",
                "- Called from: `handleOrder`",
            ]
            .join("\n")
        );
        let profile = &candidate.evidence["profile"];
        assert_eq!(profile["reason"], json!("Grew"));
        assert_eq!(profile["category"], json!("cpu"));
        assert_eq!(profile["profileType"], json!("cpu"));
        assert_eq!(profile["ownShare"], json!(30));
        assert_eq!(profile["ownShareBefore"], json!(5));
        assert_eq!(profile["lineNumber"], json!(42));
        assert_eq!(profile["functionSampleCount"], json!(300));
        assert_eq!(profile["windowStartTime"], json!(RECENT_START));
        assert_eq!(
            profile["baselineStartTime"],
            json!("2026-12-17T09:00:00.000Z")
        );
        assert_eq!(
            profile["callers"],
            json!([{ "functionName": "handleOrder", "fileName": "src/routes.ts", "share": 30 }])
        );
        assert_eq!(
            profile["callees"],
            json!([{ "functionName": "JSON.parse", "fileName": "node:internal/json", "share": 20 }])
        );
        Ok(())
    }
}

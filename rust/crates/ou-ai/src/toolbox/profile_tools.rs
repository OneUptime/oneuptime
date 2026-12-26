//! OneUptime AI's tools that read continuous profiles (`get_profile_hotspots`,
//! `compare_profiles`, `get_profile_function`; Node's `Toolbox/ProfileTools.ts`): where a service
//! spends its time or its memory, what changed between two windows, and one function's part with
//! who calls it and what it calls.
//!
//! They read a window as the Profiler's pages do ([`ou_telemetry::profile_stacks`]), so here too
//! a share is one of all its samples, and of one kind of profile: added together, nanoseconds and
//! bytes are a number of nothing.

use super::*;
use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::code_fix::profile_evidence::{format_share, resolve_kind, ProfileKind, Unit};
use crate::read_widgets::shown::{moment, window as ends_of};
use crate::read_widgets::{Column, ReadWidget, Shown};
use crate::setup_actions::words::{term, text as said, Sentence, SentenceValue};
use crate::tool_serialize::{iso, parse_js_date, TimeRange};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ClickHouseError, ParamOptions};
use ou_telemetry::profile_frames::{frame_origin, FrameOrigin, ProfileFrame};
use ou_telemetry::profile_functions::{
    are_comparable, compare_functions, share_of, ComparedPart, Direction, FunctionChange,
    FunctionPart, ProfileFunctions,
};
use ou_telemetry::profile_stacks::{NamedFunction, ProfileStack, ProfileWindow, WindowTotals};
use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// The longest window that is read.
const MAX_WINDOW_DAYS: i64 = 7;
/// How many callers and callees of a function are named.
const MAX_NEIGHBOURS: usize = 10;

/// What is said of shares that rest on too few samples.
const TOO_FEW_SAMPLES: &str = "One window holds too few samples for its shares to be compared \
     with confidence; treat the changes as hints.";
/// What is said of a window with more different stacks than are read.
const TRUNCATED: &str = "The window held more distinct stacks than are read at once; the \
     smallest are left out.";

fn read_error(error: ClickHouseError) -> String {
    format!("ClickHouse query failed: {error}")
}

/// How much of `total` a `value` is, in percent to two decimals.
fn percent(value: u64, total: u64) -> f64 {
    points(share_of(value, total))
}

/// A share or a change of one, to two decimals.
fn points(share: f64) -> f64 {
    (share * 100.0).round() / 100.0
}

/// How much of `total` a `value` is, as a person reads it.
fn share(value: u64, total: u64) -> String {
    format_share(share_of(value, total))
}

/// The Profiler's page of a window (`profilerCitationTarget`).
fn profiler_page(args: &Value, kind: Option<&ProfileKind>, window: &TimeRange) -> Value {
    let mut params = json!({ "startTime": iso(window.start), "endTime": iso(window.end) });
    if let Some(service_id) = arg_str(args, "serviceId") {
        params["serviceId"] = json!(service_id);
    }
    if let Some(kind) = kind {
        params["profileType"] = json!(kind.selection);
    }
    json!({ "type": "Profiles", "params": params })
}

/// An answer with what a person is shown of it.
fn answered(answer: Value, count: usize, details: ReadDetails) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        details: Some(details),
        ..json_outcome(answer, count)
    }
}

/// The functions a window's time went to, as a table.
fn hotspots_table(
    functions: &[FunctionPart],
    total: u64,
    kind: &ProfileKind,
    window: &TimeRange,
) -> ReadWidget {
    let columns = [
        Column::text("function", "Function"),
        Column::text("file", "File"),
        Column::text("code", "Code"),
        Column::text("self", "Self"),
        Column::text("total", "Total"),
    ];
    let cells: Vec<Vec<Shown>> = functions
        .iter()
        .map(|part| {
            vec![
                json!(shown_name(&part.function)).into(),
                json!(part.file).into(),
                json!(part.origin.describe()).into(),
                json!(share(part.self_value, total)).into(),
                json!(share(part.total_value, total)).into(),
            ]
        })
        .collect();
    let title = Sentence::plain("Where the time goes");
    let table = ReadWidget::table(&title, &columns, cells);
    // A raw type is named by the profiler that wrote it, so it is data and not a word.
    let Some(category) = kind.category else {
        let (start, end) = (iso(window.start), iso(window.end));
        return table.noting(Some(format!("{} · {start} to {end}", kind.describe())));
    };
    let mut values = ends_of(window.start, window.end);
    values.push(("kind", term(category.noun())));
    table.saying(&Sentence::of("{{kind}} · {{start}} to {{end}}", values))
}

/// The functions that took more after a change, as a table.
fn slower_table(slower: &[&FunctionChange], windows: &[TimeRange; 2]) -> ReadWidget {
    let columns = [
        Column::text("function", "Function"),
        Column::text("code", "Code"),
        Column::text("selfBefore", "Before"),
        Column::text("selfAfter", "After"),
        Column::text("change", "Change"),
    ];
    let self_share =
        |part: Option<ComparedPart>| format_share(part.map_or(0.0, |part| part.self_share));
    let cells: Vec<Vec<Shown>> = slower
        .iter()
        .map(|change| {
            vec![
                json!(shown_name(&change.function)).into(),
                json!(change.origin.describe()).into(),
                json!(self_share(change.before)).into(),
                json!(self_share(change.after)).into(),
                json!(format!("{:+.1} points", change.self_share_change)).into(),
            ]
        })
        .collect();
    let title = Sentence::plain("What got slower");
    ReadWidget::table(&title, &columns, cells).saying(&Sentence::of(
        "{{beforeStart}} to {{beforeEnd}} → {{afterStart}} to {{afterEnd}}",
        both_ends_of(windows),
    ))
}

/// The ends of the two windows of a comparison.
fn both_ends_of([before, after]: &[TimeRange; 2]) -> Vec<(&'static str, SentenceValue)> {
    vec![
        ("beforeStart", moment(before.start)),
        ("beforeEnd", moment(before.end)),
        ("afterStart", moment(after.start)),
        ("afterEnd", moment(after.end)),
    ]
}

/// A function's name as an answer writes it.
fn shown_name(function: &str) -> &str {
    match function {
        "" => "(anonymous)",
        name => name,
    }
}

/// The remarks on an answer that apply, none when there are none.
fn note(remarks: &[Option<&str>]) -> Option<String> {
    let remarks: Vec<&str> = remarks
        .iter()
        .flatten()
        .copied()
        .filter(|remark| !remark.is_empty())
        .collect();
    (!remarks.is_empty()).then(|| remarks.join(" "))
}

/// The time an argument gives.
fn time_arg(args: &Value, key: &str) -> Result<Option<DateTime<Utc>>, String> {
    arg_str(args, key)
        .map(|text| {
            parse_js_date(text).ok_or_else(|| {
                format!(
                    "{key} \"{text}\" is not a valid ISO 8601 timestamp \
                     (e.g. 2024-01-31T14:00:00Z)."
                )
            })
        })
        .transpose()
}

/// `length` before `time`.
fn before(time: DateTime<Utc>, length: ChronoDuration) -> DateTime<Utc> {
    time.checked_sub_signed(length)
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// The window two arguments give: it ends at `end` and is `length` long where they do not say.
fn window_arg(
    args: &Value,
    [start_key, end_key]: [&str; 2],
    end: DateTime<Utc>,
    length: ChronoDuration,
) -> Result<TimeRange, String> {
    let end = time_arg(args, end_key)?.unwrap_or(end);
    let start = time_arg(args, start_key)?.unwrap_or_else(|| before(end, length));
    if start >= end {
        return Err(format!("{start_key} must be before {end_key}."));
    }
    Ok(TimeRange {
        start: start.max(before(end, ChronoDuration::days(MAX_WINDOW_DAYS))),
        end,
    })
}

/// The earlier and the later window of a comparison: those on either side of a change, both as
/// long as there is time after it, or two that are named, or the last hour and the one before.
fn comparison_windows(args: &Value, now: DateTime<Utc>) -> Result<[TimeRange; 2], String> {
    if let Some(change) = time_arg(args, "changeTime")? {
        if change >= now {
            return Err(
                "changeTime must be in the past: there is nothing after it to compare yet."
                    .to_string(),
            );
        }
        let minutes = args
            .get("windowMinutes")
            .and_then(Value::as_i64)
            .unwrap_or(60)
            .clamp(5, 24 * 60);
        let length = ChronoDuration::minutes(minutes).min(now - change);
        return Ok([
            TimeRange {
                start: before(change, length),
                end: change,
            },
            TimeRange {
                start: change,
                end: change + length,
            },
        ]);
    }
    let hour = ChronoDuration::hours(1);
    let later = window_arg(args, ["afterStartTime", "afterEndTime"], now, hour)?;
    let earlier = window_arg(
        args,
        ["beforeStartTime", "beforeEndTime"],
        later.start,
        later.end - later.start,
    )?;
    Ok([earlier, later])
}

/// What a kind of profile measures and in which unit, as the fields of an answer.
fn kind_fields(kind: &ProfileKind) -> [(&'static str, Value); 2] {
    let unit = match kind.unit {
        Unit::Nanoseconds => "nanoseconds",
        Unit::Bytes => "bytes",
        Unit::Count => "count",
    };
    [
        ("measures", json!(kind.describe())),
        // A type of the customer's own is in a unit that only they know.
        ("unit", json!(kind.category.map(|_| unit))),
    ]
}

/// A window of a comparison and what its samples hold.
fn compared_window(range: &TimeRange, window: &WindowTotals) -> Value {
    json!({
        "start": range.start.to_rfc3339(),
        "end": range.end.to_rfc3339(),
        "totalValue": window.value,
        "sampleCount": window.samples,
        "truncated": window.truncated,
    })
}

fn change_json(change: &FunctionChange) -> Value {
    let share = |part: Option<ComparedPart>, share: fn(&ComparedPart) -> f64| {
        points(part.as_ref().map_or(0.0, share))
    };
    json!({
        "function": shown_name(&change.function),
        "file": change.file,
        "line": change.line,
        "code": change.origin.describe(),
        "selfBeforePct": share(change.before, |part| part.self_share),
        "selfAfterPct": share(change.after, |part| part.self_share),
        "selfDeltaPoints": points(change.self_share_change),
        "totalBeforePct": share(change.before, |part| part.total_share),
        "totalAfterPct": share(change.after, |part| part.total_share),
        "ownCodeBeforePct": share(change.before, |part| part.own_share),
        "ownCodeAfterPct": share(change.after, |part| part.own_share),
        "ownCodeDeltaPoints": points(change.own_share_change),
        "status": change.direction.as_str(),
    })
}

/// The first `limit` of the changes that `is_listed` holds for.
fn first_changes(
    changes: &[FunctionChange],
    limit: usize,
    is_listed: impl Fn(&FunctionChange) -> bool,
) -> Vec<&FunctionChange> {
    changes
        .iter()
        .filter(|change| is_listed(change))
        .take(limit)
        .collect()
}

fn changes_json(changes: &[&FunctionChange]) -> Vec<Value> {
    changes.iter().map(|change| change_json(change)).collect()
}

/// The functions next to one in its stacks, each by its name and file with the value of those
/// stacks.
#[derive(Debug, Default)]
struct Neighbours(HashMap<(String, String), u64>);

impl Neighbours {
    fn count(&mut self, functions: HashSet<(&str, &str)>, value: u64) {
        for (function, file) in functions {
            let time = self
                .0
                .entry((function.to_owned(), file.to_owned()))
                .or_default();
            *time = time.saturating_add(value);
        }
    }

    /// The first of them by their value, each with its share of a window that holds `total`.
    fn json(self, total: u64) -> Vec<Value> {
        let mut all: Vec<((String, String), u64)> = self.0.into_iter().collect();
        all.sort_by(|(one, value), (other, other_value)| {
            other_value.cmp(value).then_with(|| one.cmp(other))
        });
        all.into_iter()
            .take(MAX_NEIGHBOURS)
            .map(|((function, file), value)| {
                json!({
                    "function": shown_name(&function),
                    "file": file,
                    "value": value,
                    "sharePct": percent(value, total),
                })
            })
            .collect()
    }
}

/// What the stacks through a function say of it besides its totals.
#[derive(Debug)]
struct FunctionDetail<'a> {
    function: NamedFunction<'a>,
    /// The value of the stacks in which it is the application's own function nearest the leaf.
    own_value: u64,
    /// The value of the stacks by the line it was at.
    lines: HashMap<u32, u64>,
    callers: Neighbours,
    callees: Neighbours,
}

impl<'a> FunctionDetail<'a> {
    fn new(function: NamedFunction<'a>) -> Self {
        Self {
            function,
            own_value: 0,
            lines: HashMap::new(),
            callers: Neighbours::default(),
            callees: Neighbours::default(),
        }
    }

    /// Counts a stack: once, however often the function calls itself in it.
    fn count(&mut self, stack: &ProfileStack) {
        let frames: Vec<(ProfileFrame<'_>, &str)> = stack.frames().collect();
        let is_it = |frame: &ProfileFrame<'_>| self.function.is_in(frame);
        let is_own_code = frames
            .iter()
            .find(|(frame, frame_type)| {
                frame_origin(frame.file, frame.function, frame_type) == FrameOrigin::Own
            })
            .is_some_and(|(frame, _)| is_it(frame));
        let neighbour = |at: Option<usize>| {
            let (frame, _) = frames.get(at?)?;
            (!is_it(frame)).then_some((frame.function, frame.file))
        };
        let calls = || (0..frames.len()).filter(|at| is_it(&frames[*at].0));
        let callers: HashSet<_> = calls().filter_map(|at| neighbour(Some(at + 1))).collect();
        let callees: HashSet<_> = calls()
            .filter_map(|at| neighbour(at.checked_sub(1)))
            .collect();
        // The call nearest the leaf is the one that ran.
        let line = calls().next().map(|at| frames[at].0.line);

        if is_own_code {
            self.own_value = self.own_value.saturating_add(stack.value);
        }
        if let Some(line) = line.filter(|line| *line > 0) {
            let time = self.lines.entry(line).or_default();
            *time = time.saturating_add(stack.value);
        }
        self.callers.count(callers, stack.value);
        self.callees.count(callees, stack.value);
    }

    /// The line it took the most at.
    fn hottest_line(&self) -> Option<u32> {
        self.lines
            .iter()
            .max_by_key(|(line, value)| (**value, Reverse(**line)))
            .map(|(line, _)| *line)
    }
}

impl PgClickHouseToolExecutor {
    /// Runs one of the tools that read profiles.
    pub(super) async fn tool_ch_profiles(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        match tool_name {
            "get_profile_hotspots" => self.tool_profile_hotspots(args).await,
            "compare_profiles" => self.tool_compare_profiles(args).await,
            "get_profile_function" => self.tool_profile_function(args).await,
            other => Err(format!("Unknown profile tool '{other}'.")),
        }
    }

    /// The samples of a window that a tool may read, of the service it is asked for.
    fn profile_window<'a>(
        &'a self,
        project_id: &'a str,
        args: &Value,
        range: &TimeRange,
    ) -> Result<ProfileWindow<'a>, String> {
        let client = self
            .clickhouse
            .as_deref()
            .and_then(ClickHouseQueryClient::native_client)
            .ok_or_else(|| "ClickHouse client is not configured for profiles.".to_string())?;
        let mut window = ProfileWindow::new(client, project_id);
        window.taken_between(Some(range.start), Some(range.end));
        if let Some(scopes) = &self.telemetry_scopes {
            // Whoever may read a profile may read its samples.
            let scope = scopes
                .get("ProfileItemV3")
                .ok_or_else(|| TELEMETRY_NOT_HELD_MESSAGE.to_string())?;
            for condition in scope.conditions() {
                window.samples.push_sql(&format!(" AND {condition}"));
            }
        }
        if let Some(service_id) = arg_str(args, "serviceId") {
            window.samples.push_sql(" AND primaryEntityId = ");
            window
                .samples
                .push_text_param(&service_id.to_lowercase(), ParamOptions::plain());
        }
        Ok(window)
    }

    /// The kind of profile to read of a window: the one the tool is asked for, or CPU time, or
    /// what there is when the window has none. None when there is nothing to read.
    async fn profile_kind(
        window: &ProfileWindow<'_>,
        args: &Value,
    ) -> Result<Option<ProfileKind>, String> {
        let types: Vec<Map<String, Value>> = window
            .types()
            .await
            .map_err(read_error)?
            .into_iter()
            .map(|(profile_type, samples)| {
                Map::from_iter([
                    ("profileType".to_owned(), json!(profile_type)),
                    ("sampleCount".to_owned(), json!(samples)),
                ])
            })
            .collect();
        Ok(resolve_kind(&types, arg_str(args, "profileType")))
    }

    /// The profiles received in a window that holds no samples of the kind asked for, by their
    /// type and service, and what there is to say of it.
    async fn profiles_there_are(
        &self,
        args: &Value,
        range: &TimeRange,
    ) -> Result<(Vec<Value>, String), String> {
        let at = |time: DateTime<Utc>| {
            format!(
                "parseDateTime64BestEffort('{}')",
                ch_escape(&time.to_rfc3339())
            )
        };
        let mut conditions = vec![
            format!("startTime >= {}", at(range.start)),
            format!("startTime <= {}", at(range.end)),
        ];
        if let Some(service_id) = arg_str(args, "serviceId") {
            let service_id = ch_escape(&service_id.to_lowercase());
            conditions.push(format!("primaryEntityId = '{service_id}'"));
        }
        let query = ChSelectQuery::new(
            "profileType, primaryEntityId AS serviceId, count() AS profileCount",
            "ProfileItemV3",
            conditions,
            "GROUP BY profileType, serviceId \
             ORDER BY profileCount DESC, profileType, serviceId LIMIT 25",
        );
        let profiles = self.run_ch_select(&query).await?;
        let note = match profiles.is_empty() {
            true => {
                "No profiles were received in this window. The service may not be profiled, or \
                 the window may be before profiling started or past the data retention."
            }
            false => {
                "The window holds no samples of the profile asked for. These are the profiles it \
                 holds: name one of their types as profileType."
            }
        };
        Ok((profiles, note.to_string()))
    }

    async fn tool_profile_hotspots(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 10, 25) as usize;
        let only_own_code = args.get("onlyOwnCode").and_then(Value::as_bool) == Some(true);
        let hour = ChronoDuration::hours(1);
        let range = window_arg(args, ["startTime", "endTime"], Utc::now(), hour)?;
        let label = Sentence::of(
            "Profile hotspots, {{start}} to {{end}}",
            ends_of(range.start, range.end),
        );
        let project_id = self.caller.project_id.to_string();
        let mut window = self.profile_window(&project_id, args, &range)?;

        let kind = Self::profile_kind(&window, args).await?;
        let read = match &kind {
            Some(kind) => {
                window.of_types(&kind.types);
                let read = ProfileFunctions::read(&window).await.map_err(read_error)?;
                Some((kind, read)).filter(|(_, (_, window))| window.value > 0)
            }
            None => None,
        };
        let Some((kind, (functions, window))) = read else {
            let (profiles, note) = self.profiles_there_are(args, &range).await?;
            let count = profiles.len();
            return Ok(answered(
                json!({
                    "tool": "get_profile_hotspots",
                    "windowTotal": 0,
                    "hotspots": [],
                    "profiles": profiles,
                    "note": note,
                    "count": count,
                }),
                count,
                ReadDetails::of(label, Some(profiler_page(args, None, &range))),
            ));
        };

        // Asked for the application's own code, a parser whose time all goes to the runtime's own
        // JSON code leads, though it has no time of its own.
        let mut functions = functions.into_parts();
        if only_own_code {
            functions.retain(|part| part.origin == FrameOrigin::Own);
            functions.sort_by_key(|part| Reverse((part.own_value, part.total_value)));
        } else {
            functions.sort_by_key(|part| Reverse((part.self_value, part.total_value)));
        }
        functions.truncate(limit);
        let hotspots: Vec<Value> = functions
            .iter()
            .enumerate()
            .map(|(at, part)| {
                json!({
                    "rank": at + 1,
                    "function": shown_name(&part.function),
                    "file": part.file,
                    "line": part.line,
                    "code": part.origin.describe(),
                    "selfValue": part.self_value,
                    "totalValue": part.total_value,
                    "ownValue": part.own_value,
                    "sampleCount": part.sample_count,
                    "selfSharePct": percent(part.self_value, window.value),
                    "totalSharePct": percent(part.total_value, window.value),
                    "ownCodeSharePct": percent(part.own_value, window.value),
                })
            })
            .collect();
        let count = hotspots.len();
        let table = (count > 0).then(|| hotspots_table(&functions, window.value, kind, &range));
        let mut answer = json!({
            "tool": "get_profile_hotspots",
            "windowTotal": window.value,
            "windowSampleCount": window.samples,
            "truncated": window.truncated,
            "onlyOwnCode": only_own_code,
            "hotspots": hotspots,
            "profiles": hotspots,
            "note": note(&[Some(kind.note().trim()), window.truncated.then_some(TRUNCATED)]),
            "count": count,
        });
        for (name, value) in kind_fields(kind) {
            answer[name] = value;
        }
        let page = profiler_page(args, Some(kind), &range);
        let details = ReadDetails::of(label, Some(page)).showing(table);
        Ok(answered(answer, count, details))
    }

    async fn tool_compare_profiles(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let windows = comparison_windows(args, Utc::now())?;
        let [before, after] = &windows;
        let label = Sentence::of(
            "Profile comparison, {{beforeStart}} to {{beforeEnd}} vs {{afterStart}} to {{afterEnd}}",
            both_ends_of(&windows),
        );
        let limit = arg_limit(args, 8, 20) as usize;
        let project_id = self.caller.project_id.to_string();
        let both = TimeRange {
            start: before.start.min(after.start),
            end: before.end.max(after.end),
        };

        let both_windows = self.profile_window(&project_id, args, &both)?;
        let Some(kind) = Self::profile_kind(&both_windows, args).await? else {
            let (profiles, note) = self.profiles_there_are(args, &both).await?;
            let nothing = WindowTotals::default();
            return Ok(answered(
                json!({
                    "tool": "compare_profiles",
                    "beforeWindow": compared_window(before, &nothing),
                    "afterWindow": compared_window(after, &nothing),
                    "slower": [],
                    "faster": [],
                    "ownCodeGrowth": [],
                    "profiles": profiles,
                    "note": note,
                    "count": 0,
                }),
                0,
                ReadDetails::of(label, Some(profiler_page(args, None, &both))),
            ));
        };

        let mut earlier = self.profile_window(&project_id, args, before)?;
        let mut later = self.profile_window(&project_id, args, after)?;
        earlier.of_types(&kind.types);
        later.of_types(&kind.types);
        let ((earlier, earlier_window), (later, later_window)) = tokio::try_join!(
            ProfileFunctions::read(&earlier),
            ProfileFunctions::read(&later)
        )
        .map_err(read_error)?;
        let mut changes = compare_functions((&earlier, &earlier_window), (&later, &later_window));

        let slower = first_changes(&changes, limit, |change| {
            matches!(change.direction, Direction::Slower | Direction::New)
        });
        let table = (!slower.is_empty()).then(|| slower_table(&slower, &windows));
        let slower = changes_json(&slower);
        let faster = changes_json(&first_changes(&changes, limit, |change| {
            matches!(change.direction, Direction::Faster | Direction::Gone)
        }));
        // A parser whose time went to the runtime's own JSON code shows no growth of its own, but
        // it is the code to change.
        changes.sort_by(|one, other| other.own_share_change.total_cmp(&one.own_share_change));
        let own_growth = changes_json(&first_changes(&changes, limit, |change| {
            change.moved_own_code() && change.own_share_change > 0.0
        }));

        let is_truncated = earlier_window.truncated || later_window.truncated;
        let is_comparable = are_comparable(&earlier_window, &later_window);
        let count = slower.len() + faster.len();
        let mut answer = json!({
            "tool": "compare_profiles",
            "beforeWindow": compared_window(before, &earlier_window),
            "afterWindow": compared_window(after, &later_window),
            "slower": slower,
            "faster": faster,
            "ownCodeGrowth": own_growth,
            "note": note(&[
                Some(kind.note().trim()),
                is_truncated.then_some(TRUNCATED),
                (!is_comparable).then_some(TOO_FEW_SAMPLES),
            ]),
            "count": count,
        });
        for (name, value) in kind_fields(&kind) {
            answer[name] = value;
        }
        let page = profiler_page(args, Some(&kind), after);
        let details = ReadDetails::of(label, Some(page)).showing(table);
        Ok(answered(answer, count, details))
    }

    async fn tool_profile_function(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let name =
            arg_str(args, "functionName").ok_or_else(|| "functionName is required.".to_string())?;
        let hour = ChronoDuration::hours(1);
        let range = window_arg(args, ["startTime", "endTime"], Utc::now(), hour)?;
        let before_keys = ["beforeStartTime", "beforeEndTime"];
        let before = before_keys
            .iter()
            .all(|key| arg_str(args, key).is_some())
            .then(|| window_arg(args, before_keys, range.start, hour))
            .transpose()?;
        let details = |kind: Option<&ProfileKind>| {
            let mut values = ends_of(range.start, range.end);
            values.push(("function", said(name)));
            let label = Sentence::of("Profile of {{function}}, {{start}} to {{end}}", values);
            ReadDetails::of(label, Some(profiler_page(args, kind, &range)))
        };
        let project_id = self.caller.project_id.to_string();
        let mut window = self.profile_window(&project_id, args, &range)?;
        let not_found = |kind: Option<&ProfileKind>, note: String| {
            answered(
                json!({
                    "tool": "get_profile_function",
                    "functionName": name,
                    "found": false,
                    "note": note,
                    "count": 0,
                }),
                0,
                details(kind),
            )
        };

        let Some(kind) = Self::profile_kind(&window, args).await? else {
            let (_, note) = self.profiles_there_are(args, &range).await?;
            return Ok(not_found(None, note));
        };
        window.of_types(&kind.types);
        let not_in_window = || {
            let note = format!(
                "{name} took no {} in this window. Check its name against get_profile_hotspots, \
                 or try a wider window.",
                kind.describe()
            );
            not_found(Some(&kind), note)
        };
        let file = match arg_str(args, "fileName") {
            Some(file) => file.to_owned(),
            None => match heaviest_file(&window, name).await? {
                Some(file) => file,
                None => return Ok(not_in_window()),
            },
        };

        let function = NamedFunction {
            name,
            file: Some(&file),
        };
        let mut detail = FunctionDetail::new(function);
        let (totals, part) = window
            .read_function(&function, |stack| detail.count(stack))
            .await
            .map_err(read_error)?;
        if part.total_value == 0 {
            return Ok(not_in_window());
        }
        let before = match before {
            Some(before) => {
                let mut window = self.profile_window(&project_id, args, &before)?;
                window.of_types(&kind.types);
                Some(window.totals_of(&function).await.map_err(read_error)?)
            }
            None => None,
        };
        let is_comparable = before.is_none_or(|(before, _)| are_comparable(&before, &totals));
        let before = before.map(|(before, part)| {
            json!({
                "beforeSelfSharePct": percent(part.self_value, before.value),
                "beforeTotalSharePct": percent(part.total_value, before.value),
                "beforeWindowTotal": before.value,
                "beforeWindowSampleCount": before.samples,
            })
        });
        let mut answer = json!({
            "tool": "get_profile_function",
            "found": true,
            "functionName": name,
            "fileName": file,
            "hottestLine": detail.hottest_line(),
            "windowTotal": totals.value,
            "windowSampleCount": totals.samples,
            "truncated": totals.truncated,
            "selfValue": part.self_value,
            "totalValue": part.total_value,
            "ownValue": detail.own_value,
            "sampleCount": part.samples,
            "selfSharePct": percent(part.self_value, totals.value),
            "totalSharePct": percent(part.total_value, totals.value),
            "ownCodeSharePct": percent(detail.own_value, totals.value),
            "callers": detail.callers.json(totals.value),
            "callees": detail.callees.json(totals.value),
            "beforeComparison": before,
            "note": note(&[
                Some(kind.note().trim()),
                totals.truncated.then_some(TRUNCATED),
                (!is_comparable).then_some(TOO_FEW_SAMPLES),
            ]),
            "count": 1,
        });
        for (name, value) in kind_fields(&kind) {
            answer[name] = value;
        }
        Ok(answered(answer, 1, details(Some(&kind))))
    }
}

/// The file in which the functions named `name` take the most time of a window: programs have
/// many a `handle`, and what is added up over them is nobody's.
async fn heaviest_file(window: &ProfileWindow<'_>, name: &str) -> Result<Option<String>, String> {
    let mut functions = ProfileFunctions::default();
    let any_file = NamedFunction { name, file: None };
    window
        .read_function(&any_file, |stack| functions.count(stack))
        .await
        .map_err(read_error)?;
    let mut named = functions.into_parts();
    named.retain(|part| part.function == name);
    named.sort_by_key(|part| Reverse(part.total_value));
    Ok(named.into_iter().next().map(|part| part.file))
}

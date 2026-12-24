//! Continuous profiles: where a service spends its CPU time or memory, what took more of it after
//! a change, and one function's part with who calls it and what it calls
//! (`Common/Server/Utils/AI/Toolbox/ProfileTools.ts`, `Server/Utils/Profile/ProfileEvidence.ts`).

use chrono::{DateTime, Duration, Utc};
use ou_ai::read_widgets::{Column, ReadWidget};
use ou_ai::setup_actions::words::{term, text as said, Sentence};
use ou_telemetry::profile_frames::{frame_origin, FrameOrigin};
use serde_json::{json, Map, Value};

use super::args::{iso, parse_date, Args, TimeRange};
use super::citation::CitationTarget;
use super::error::ToolError;
use super::profile_kinds::{format_share, format_value, resolve_kind, share_of, Kind};
use super::read::{number, rows_of, text, Reader};
use super::serialize::{serialize_rows, serialize_text, Row, Serialized, HIDE_ALL};
use super::shown::{cells_of, moment, window as window_of};
use super::ToolOutput;

/// The longest window a profile is read in.
const MAX_WINDOW_DAYS: i64 = 7;

/// How far a share of the time moves, in percentage points, before it is more than noise.
const NOISE_FLOOR_POINTS: f64 = 0.5;

/// The fewest samples two windows are compared with confidence on.
const MIN_WINDOW_SAMPLES: f64 = 50.0;

/// How many frames away from a function its callers and callees are asked for: each is two levels
/// of JSON, of which an answer is read 127 deep.
const MAX_FRAMES: usize = 60;

const SHARES_EXPLAINED: &str = "self = time in the function's own code, total = the function and everything it calls, ownCode (the application's own functions only) = the function with the library, runtime and system code it calls down to the next function of the application's own - the time a change to it can win back - each as a share of the whole window.";

fn window_text(window: TimeRange) -> String {
    format!("{} to {}", iso(window.start), iso(window.end))
}

/// The Profiler, opened on what was read.
fn profiler_page(
    service_id: Option<&str>,
    kind: Option<&Kind>,
    window: TimeRange,
) -> CitationTarget {
    let mut page = CitationTarget::page("Profiles")
        .with("startTime", iso(window.start))
        .with("endTime", iso(window.end));
    if let Some(service_id) = service_id {
        page = page.with("serviceId", service_id);
    }
    if let Some(kind) = kind {
        page = page.with("profileType", kind.selection.as_str());
    }
    page
}

/// What a window with no profiles says, rather than show nothing.
fn no_profiles(service_id: Option<&str>, window: TimeRange, label: Sentence) -> ToolOutput {
    ToolOutput::of(
        Serialized {
            text: format!(
                "No profiles were received {}between {}. The service may not be profiled (see the setup guide in Profiles), or this window may be before profiling started or past the data retention.",
                if service_id.is_some() { "for this service " } else { "" },
                window_text(window)
            ),
            row_count: 0,
            redaction_count: 0,
            is_truncated: false,
        },
        label,
        profiler_page(service_id, None, window),
    )
}

/// What one scope's profiles are read with: the service, when one is named, and the window.
fn scope(service_id: Option<&str>, window: TimeRange) -> Map<String, Value> {
    let mut body = Map::from_iter([
        ("startTime".to_owned(), json!(iso(window.start))),
        ("endTime".to_owned(), json!(iso(window.end))),
    ]);
    if let Some(service_id) = service_id {
        body.insert("serviceIds".to_owned(), json!([service_id]));
    }
    body
}

async fn kind_of(
    read: Reader<'_>,
    args: &Args<'_>,
    service_id: Option<&str>,
    window: TimeRange,
) -> Result<Option<Kind>, ToolError> {
    let answer = read
        .post(
            "/api/telemetry/profiles/profile-types",
            Value::Object(scope(service_id, window)),
        )
        .await?;
    Ok(resolve_kind(
        &rows_of(&answer, "profileTypes"),
        args.string("profileType"),
    ))
}

/// A function of a profile, as the routes answer one.
struct Function {
    name: String,
    file: String,
    line: f64,
    frame_type: String,
}

impl Function {
    fn of(row: &Map<String, Value>) -> Self {
        Self {
            name: text(row, "functionName").unwrap_or_default(),
            file: text(row, "fileName").unwrap_or_default(),
            line: number(row, "lineNumber").unwrap_or(0.0),
            frame_type: text(row, "frameType").unwrap_or_default(),
        }
    }

    fn origin(&self) -> FrameOrigin {
        frame_origin(&self.file, &self.name, &self.frame_type)
    }

    fn shown_name(&self) -> &str {
        match self.name.is_empty() {
            true => "(anonymous)",
            false => &self.name,
        }
    }

    /// Its name, and its file when the profile has one (`describeFrame`).
    fn describe(&self) -> String {
        match self.file.is_empty() {
            true => self.shown_name().to_owned(),
            false => format!("{} ({})", self.shown_name(), self.file),
        }
    }
}

/// `get_profile_hotspots`: the functions a window's time or memory went to.
pub(super) async fn get_profile_hotspots(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let window = args.time_range(1, MAX_WINDOW_DAYS)?;
    let limit = usize::try_from(args.number("limit", 10, 1, 25)).unwrap_or(10);
    let only_own_code = args.boolean("onlyOwnCode") == Some(true);
    let service_id = args.string("serviceId");
    let label = Sentence::of(
        "Profile hotspots, {{start}} to {{end}}",
        window_of(window.start, window.end),
    );
    let Some(kind) = kind_of(read, &args, service_id, window).await? else {
        return Ok(no_profiles(service_id, window, label));
    };
    let mut body = scope(service_id, window);
    body.insert("profileTypes".to_owned(), json!(kind.types));
    body.insert("limit".to_owned(), json!(500));
    body.insert("sortBy".to_owned(), json!("selfValue"));
    let list = read
        .post("/api/telemetry/profiles/function-list", Value::Object(body))
        .await?;
    let list = list.as_object().cloned().unwrap_or_default();
    let total = number(&list, "windowTotal").unwrap_or(0.0);
    if total <= 0.0 {
        return Ok(no_profiles(service_id, window, label));
    }

    let mut functions = rows_of(&Value::Object(list.clone()), "functions");
    if only_own_code {
        // Ranked by their own-code time: a parser whose time all goes to JSON.parse leads,
        // though it has no self time of its own.
        functions.retain(|row| Function::of(row).origin() == FrameOrigin::Own);
        let own = |row: &Map<String, Value>| number(row, "ownValue").unwrap_or(0.0);
        functions.sort_by(|a, b| own(b).total_cmp(&own(a)));
    }
    let rows: Vec<Row> = functions
        .iter()
        .take(limit)
        .zip(1..)
        .map(|(row, rank)| {
            let function = Function::of(row);
            let value = |key: &str| number(row, key).unwrap_or(0.0);
            let share = |key: &str| format_share(share_of(value(key), total));
            vec![
                ("rank", json!(rank)),
                ("function", json!(function.shown_name())),
                ("file", json!(function.file)),
                (
                    "line",
                    match function.line > 0.0 {
                        true => json!(function.line),
                        false => Value::Null,
                    },
                ),
                ("code", json!(function.origin().describe())),
                ("self", json!(share("selfValue"))),
                ("total", json!(share("totalValue"))),
                (
                    "ownCode",
                    match value("ownValue") > 0.0 {
                        true => json!(share("ownValue")),
                        false => Value::Null,
                    },
                ),
                (
                    "selfValue",
                    json!(format_value(value("selfValue"), kind.unit)),
                ),
            ]
        })
        .collect();
    let is_cut = list.get("truncated").and_then(Value::as_bool) == Some(true);
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = format!(
        "{}{}, {}: {} samples, {} in all. {SHARES_EXPLAINED}{}\n{}",
        kind.describe(),
        kind.note(),
        window_text(window),
        number(&list, "windowSampleCount").unwrap_or(0.0),
        format_value(total, kind.unit),
        match is_cut {
            true => " The window held more distinct stacks than are read at once; the smallest are left out.",
            false => "",
        },
        result.text
    );
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            Column::text("function", "Function"),
            Column::text("file", "File"),
            Column::text("code", "Code"),
            Column::text("self", "Self"),
            Column::text("total", "Total"),
        ];
        let title = Sentence::plain("Where the time goes");
        let table = ReadWidget::table(&title, &columns, cells_of(&rows, &columns));
        // A raw type is named by the profiler that wrote it, so it is data and not a word.
        let Some(noun) = kind.noun() else {
            return table.noting(Some(format!(
                "{} · {}",
                kind.describe(),
                window_text(window)
            )));
        };
        let mut values = window_of(window.start, window.end);
        values.push(("kind", term(noun)));
        table.saying(&Sentence::of("{{kind}} · {{start}} to {{end}}", values))
    });
    Ok(ToolOutput::of(
        result,
        label,
        profiler_page(service_id, Some(&kind), window),
    )
    .showing(table))
}

/// The two windows a comparison reads (`getComparisonWindows`): as long before a change as after
/// it, the two that are named, or the last hour and the one before.
fn comparison_windows(args: &Args<'_>) -> Result<(TimeRange, TimeRange), ToolError> {
    if let Some(text) = args.string("changeTime") {
        let change = parse_date(text).ok_or_else(|| {
            ToolError::bad_data(format!(
                "changeTime \"{text}\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T14:00:00Z)."
            ))
        })?;
        let minutes = args.number("windowMinutes", 60, 5, 24 * 60);
        let after_end = (change + Duration::minutes(minutes)).min(args.now());
        if after_end <= change {
            return Err(ToolError::bad_data(
                "changeTime must be in the past: there is nothing after it to compare yet.",
            ));
        }
        return Ok((
            as_long_before(change, after_end - change),
            TimeRange {
                start: change,
                end: after_end,
            },
        ));
    }
    let after = args.time_range_of("afterStartTime", "afterEndTime", 1, MAX_WINDOW_DAYS)?;
    let names_before =
        args.string("beforeStartTime").is_some() || args.string("beforeEndTime").is_some();
    let before = match names_before {
        true => args.time_range_of("beforeStartTime", "beforeEndTime", 1, MAX_WINDOW_DAYS)?,
        false => as_long_before(after.start, after.end - after.start),
    };
    Ok((before, after))
}

fn as_long_before(end: DateTime<Utc>, length: Duration) -> TimeRange {
    TimeRange {
        start: end - length,
        end,
    }
}

/// How much a share of the time changed: `+3.2 points`.
fn points(change: f64) -> String {
    format!("{}{change:.1} points", if change >= 0.0 { "+" } else { "" })
}

/// `compare_profiles`: the functions that took more, and less, of the time after a change.
pub(super) async fn compare_profiles(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let (before, after) = comparison_windows(&args)?;
    let limit = usize::try_from(args.number("limit", 8, 1, 20)).unwrap_or(8);
    let service_id = args.string("serviceId");
    let windows = vec![
        ("beforeStart", moment(before.start)),
        ("beforeEnd", moment(before.end)),
        ("afterStart", moment(after.start)),
        ("afterEnd", moment(after.end)),
    ];
    let label = Sentence::of(
        "Profile comparison, {{beforeStart}} to {{beforeEnd}} vs {{afterStart}} to {{afterEnd}}",
        windows.clone(),
    );
    let both = TimeRange {
        start: before.start,
        end: after.end,
    };
    let Some(kind) = kind_of(read, &args, service_id, both).await? else {
        return Ok(no_profiles(service_id, both, label));
    };
    let mut body = Map::from_iter([
        ("beforeStartTime".to_owned(), json!(iso(before.start))),
        ("beforeEndTime".to_owned(), json!(iso(before.end))),
        ("afterStartTime".to_owned(), json!(iso(after.start))),
        ("afterEndTime".to_owned(), json!(iso(after.end))),
        ("profileTypes".to_owned(), json!(kind.types)),
        ("limit".to_owned(), json!(200)),
    ]);
    if let Some(service_id) = service_id {
        body.insert("serviceIds".to_owned(), json!([service_id]));
    }
    let comparison = read
        .post(
            "/api/telemetry/profiles/function-comparison",
            Value::Object(body),
        )
        .await?;
    let changes = rows_of(&comparison, "changes");
    let figure = |window: &str, key: &str| {
        comparison
            .get(window)
            .and_then(Value::as_object)
            .and_then(|window| number(window, key))
            .unwrap_or(0.0)
    };

    let change = |row: &Map<String, Value>, key: &str| number(row, key).unwrap_or(0.0);
    let share = |row: &Map<String, Value>, window: &str, key: &str| {
        format_share(
            row.get(window)
                .and_then(Value::as_object)
                .and_then(|share| number(share, key))
                .unwrap_or(0.0),
        )
    };
    let direction = |row: &Map<String, Value>| text(row, "direction").unwrap_or_default();
    let moved = |directions: [&str; 2], grew: bool| -> Vec<Row> {
        let mut rows: Vec<&Map<String, Value>> = changes
            .iter()
            .filter(|row| directions.contains(&direction(row).as_str()))
            .collect();
        rows.sort_by(|a, b| {
            let (a, b) = (change(a, "selfShareChange"), change(b, "selfShareChange"));
            match grew {
                true => b.total_cmp(&a),
                false => a.total_cmp(&b),
            }
        });
        rows.into_iter()
            .take(limit)
            .map(|row| {
                let function = Function::of(row);
                vec![
                    ("function", json!(function.shown_name())),
                    ("file", json!(function.file)),
                    ("code", json!(function.origin().describe())),
                    ("selfBefore", json!(share(row, "before", "selfShare"))),
                    ("selfAfter", json!(share(row, "after", "selfShare"))),
                    ("change", json!(points(change(row, "selfShareChange")))),
                    ("totalBefore", json!(share(row, "before", "totalShare"))),
                    ("totalAfter", json!(share(row, "after", "totalShare"))),
                    ("status", json!(direction(row))),
                ]
            })
            .collect()
    };
    let slower = moved(["slower", "new"], true);
    let faster = moved(["faster", "gone"], false);
    // The application's own functions whose own-code time grew: a parser whose time went to
    // JSON.parse shows no self growth, but it is the code to change.
    let mut own: Vec<&Map<String, Value>> = changes
        .iter()
        .filter(|row| {
            change(row, "ownShareChange") >= NOISE_FLOOR_POINTS
                && Function::of(row).origin() == FrameOrigin::Own
        })
        .collect();
    own.sort_by(|a, b| change(b, "ownShareChange").total_cmp(&change(a, "ownShareChange")));
    let own: Vec<Row> = own
        .into_iter()
        .take(limit)
        .map(|row| {
            let function = Function::of(row);
            vec![
                ("function", json!(function.shown_name())),
                ("file", json!(function.file)),
                ("ownCodeBefore", json!(share(row, "before", "ownShare"))),
                ("ownCodeAfter", json!(share(row, "after", "ownShare"))),
                ("change", json!(points(change(row, "ownShareChange")))),
            ]
        })
        .collect();

    let is_footed = ["before", "after"].into_iter().all(|window| {
        figure(window, "windowTotal") > 0.0
            && figure(window, "windowSampleCount") >= MIN_WINDOW_SAMPLES
    });
    let header = format!(
        "{}{}. Before: {} ({} samples). After: {} ({} samples). Shares are of each window's own total; \"points\" are percentage points of self share.{}",
        kind.describe(),
        kind.note(),
        window_text(before),
        figure("before", "windowSampleCount"),
        window_text(after),
        figure("after", "windowSampleCount"),
        match is_footed {
            true => "",
            false => " One window holds too few samples for its shares to be compared with confidence; treat the changes as hints.",
        }
    );
    let row_count = slower.len() + faster.len() + own.len();
    let mut parts = vec![header];
    let (mut redaction_count, mut is_truncated) = (0, false);
    for (rows, heading, none) in [
        (
            &slower,
            "Took a bigger share after (slower or new):",
            "No function's share grew past the noise floor.",
        ),
        (
            &faster,
            "Took a smaller share after (faster or gone):",
            "No function's share shrank past the noise floor.",
        ),
        (
            &own,
            "The application's own functions whose own-code share grew (the function with the library and runtime code it calls - the code to change):",
            "No function of the application's own code grew past the noise floor.",
        ),
    ] {
        let written = serialize_rows(rows, HIDE_ALL);
        redaction_count += written.redaction_count;
        is_truncated |= written.is_truncated;
        parts.push(match rows.is_empty() {
            true => none.to_owned(),
            false => format!("{heading}\n{}", written.text),
        });
    }
    let table = (!slower.is_empty()).then(|| {
        let columns = [
            Column::text("function", "Function"),
            Column::text("code", "Code"),
            Column::text("selfBefore", "Before"),
            Column::text("selfAfter", "After"),
            Column::text("change", "Change"),
        ];
        let title = Sentence::plain("What got slower");
        ReadWidget::table(&title, &columns, cells_of(&slower, &columns)).saying(&Sentence::of(
            "{{beforeStart}} to {{beforeEnd}} → {{afterStart}} to {{afterEnd}}",
            windows,
        ))
    });
    Ok(ToolOutput::of(
        Serialized {
            text: parts.join("\n\n"),
            row_count,
            redaction_count,
            is_truncated,
        },
        label,
        profiler_page(service_id, Some(&kind), after),
    )
    .showing(table))
}

/// A frame of the trees a focused function is answered with (`ProfileTreeNode`).
struct Node {
    function: Function,
    self_value: f64,
    total_value: f64,
    children: Vec<Node>,
}

impl Node {
    fn of(value: Option<&Value>) -> Self {
        let row = value
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        Self {
            function: Function::of(&row),
            self_value: number(&row, "selfValue").unwrap_or(0.0),
            total_value: number(&row, "totalValue").unwrap_or(0.0),
            children: row
                .get("children")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|child| Self::of(Some(child)))
                .collect(),
        }
    }

    /// The children, the one most time went to first.
    fn heaviest(&self) -> Vec<&Self> {
        let mut children: Vec<&Self> = self.children.iter().collect();
        children.sort_by(|a, b| b.total_value.total_cmp(&a.total_value));
        children
    }

    /// The time of the stacks below it that reach no code of the application's own.
    fn without_own_code(&self) -> f64 {
        if self.function.origin() == FrameOrigin::Own {
            return 0.0;
        }
        self.self_value.max(0.0)
            + self
                .children
                .iter()
                .map(Self::without_own_code)
                .sum::<f64>()
    }
}

/// The time spent in the focused function and in other code it calls, down to the next function
/// of the application's own (`getOwnCodeValue`), from the tree of what it calls: its self time,
/// and that of each chain that reaches no other own function.
fn own_code_value(self_value: f64, total_value: f64, callees: &Node) -> f64 {
    let below: f64 = callees.children.iter().map(Node::without_own_code).sum();
    (self_value.max(0.0) + below).min(total_value.max(0.0))
}

/// What a function spends its time calling, heaviest first (`getTopCallees`): each function below
/// it once, with all the time spent in it and below it.
fn top_callees(callees: &Node, limit: usize) -> Vec<(String, &'static str, f64)> {
    type Key<'a> = (&'a str, &'a str);
    fn walk<'a>(
        node: &'a Node,
        path: &mut Vec<Key<'a>>,
        found: &mut Vec<(Key<'a>, &'a Function, f64)>,
    ) {
        for child in &node.children {
            let key = (child.function.name.as_str(), child.function.file.as_str());
            // Met again lower in the same chain, it is counted with its first occurrence.
            if !path.contains(&key) {
                match found.iter_mut().find(|(known, ..)| *known == key) {
                    Some((_, _, value)) => *value += child.total_value,
                    None => found.push((key, &child.function, child.total_value)),
                }
            }
            path.push(key);
            walk(child, path, found);
            path.pop();
        }
    }
    let mut found = Vec::new();
    walk(callees, &mut Vec::new(), &mut found);
    found.sort_by(|a, b| b.2.total_cmp(&a.2));
    found
        .into_iter()
        .take(limit)
        .map(|(_, function, value)| (function.describe(), function.origin().describe(), value))
        .collect()
}

/// The heaviest chains that call a function, each its direct caller first (`getTopCallerChains`).
fn top_caller_chains(callers: &Node, limit: usize, depth: usize) -> Vec<(Vec<String>, f64)> {
    callers
        .heaviest()
        .into_iter()
        .take(limit)
        .map(|first| {
            let mut frames = Vec::new();
            let mut next = Some(first);
            while let Some(node) = next.filter(|_| frames.len() < depth) {
                frames.push(node.function.describe());
                next = node.heaviest().into_iter().next();
            }
            (frames, first.total_value)
        })
        .collect()
}

/// A function's part of a window.
struct Focus {
    line: f64,
    self_value: f64,
    total_value: f64,
    own_value: f64,
    sample_count: f64,
    window_total: f64,
    window_samples: f64,
    frame_type: String,
    callers: Node,
    callees: Node,
    is_cut: bool,
}

async fn focus(
    read: Reader<'_>,
    function_name: &str,
    file_name: &str,
    service_id: Option<&str>,
    kind: &Kind,
    window: TimeRange,
) -> Result<Focus, ToolError> {
    let mut body = scope(service_id, window);
    body.insert("functionName".to_owned(), json!(function_name));
    body.insert("fileName".to_owned(), json!(file_name));
    body.insert("profileTypes".to_owned(), json!(kind.types));
    body.insert("maxFrames".to_owned(), json!(MAX_FRAMES));
    let answer = read
        .post(
            "/api/telemetry/profiles/function-focus",
            Value::Object(body),
        )
        .await?;
    let callees = Node::of(answer.get("callees"));
    let callers = Node::of(answer.get("callers"));
    let row = answer.as_object().cloned().unwrap_or_default();
    let figure = |key: &str| number(&row, key).unwrap_or(0.0);
    let (self_value, total_value) = (figure("selfValue"), figure("totalValue"));
    Ok(Focus {
        line: figure("lineNumber"),
        self_value,
        total_value,
        own_value: own_code_value(self_value, total_value, &callees),
        sample_count: figure("sampleCount"),
        window_total: figure("windowTotal"),
        window_samples: figure("windowSampleCount"),
        frame_type: callees.function.frame_type.clone(),
        callers,
        callees,
        is_cut: row.get("truncated").and_then(Value::as_bool) == Some(true),
    })
}

/// `get_profile_function`: one function's part of a window, who calls it and what it calls.
pub(super) async fn get_profile_function(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let name = args
        .string("functionName")
        .ok_or_else(|| ToolError::bad_data("functionName is required."))?;
    let window = args.time_range(1, MAX_WINDOW_DAYS)?;
    let before_window = match args
        .string("beforeStartTime")
        .and(args.string("beforeEndTime"))
    {
        Some(_) => {
            Some(args.time_range_of("beforeStartTime", "beforeEndTime", 1, MAX_WINDOW_DAYS)?)
        }
        None => None,
    };
    let service_id = args.string("serviceId");
    let mut values = window_of(window.start, window.end);
    values.push(("function", said(name)));
    let label = Sentence::of("Profile of {{function}}, {{start}} to {{end}}", values);
    let Some(kind) = kind_of(read, &args, service_id, window).await? else {
        return Ok(no_profiles(service_id, window, label));
    };
    let page = profiler_page(service_id, Some(&kind), window);
    let not_there = |label: Sentence, page: CitationTarget| {
        let text = format!(
            "{name} took no {} between {}{}. Check its name against get_profile_hotspots, or try a wider window.",
            kind.describe(),
            window_text(window),
            if service_id.is_some() { " in this service" } else { "" }
        );
        let nothing = Serialized {
            text,
            row_count: 0,
            redaction_count: 0,
            is_truncated: false,
        };
        ToolOutput::of(nothing, label, page)
    };

    // Its file, when the call names none: the one it took the most time in.
    let mut other_files: Vec<String> = Vec::new();
    let file = match args.raw("fileName").and_then(Value::as_str) {
        Some(file) => file.to_owned(),
        None => {
            let mut body = scope(service_id, window);
            body.insert("profileTypes".to_owned(), json!(kind.types));
            body.insert("limit".to_owned(), json!(500));
            body.insert("sortBy".to_owned(), json!("totalValue"));
            let list = read
                .post("/api/telemetry/profiles/function-list", Value::Object(body))
                .await?;
            let mut files = rows_of(&list, "functions")
                .into_iter()
                .map(|row| Function::of(&row))
                .filter(|function| function.name == name)
                .map(|function| function.file);
            let Some(first) = files.next() else {
                return Ok(not_there(label, page));
            };
            other_files.extend(files.take(5));
            first
        }
    };

    let found = focus(read, name, &file, service_id, &kind, window).await?;
    if found.total_value <= 0.0 {
        return Ok(not_there(label, page));
    }
    let before = match before_window {
        Some(window) => Some((
            window,
            focus(read, name, &file, service_id, &kind, window).await?,
        )),
        None => None,
    };
    let mut written = evidence(
        name,
        &file,
        &found,
        before.as_ref(),
        &other_files,
        &kind,
        window,
    );
    let note = kind.note();
    if !note.is_empty() {
        written.push_str(&format!("\nNote:{note}"));
    }
    Ok(ToolOutput::of(serialize_text(&written, 1), label, page))
}

/// A function's part of a window, as an engineer or a model reads it (`ProfileEvidence.toText`).
fn evidence(
    name: &str,
    file: &str,
    found: &Focus,
    before: Option<&(TimeRange, Focus)>,
    other_files: &[String],
    kind: &Kind,
    window: TimeRange,
) -> String {
    let share = |value: f64| format_share(share_of(value, found.window_total));
    let place = match (file.is_empty(), found.line > 0.0) {
        (true, _) => "(no file recorded)".to_owned(),
        (false, true) => format!("{file}:{}", found.line),
        (false, false) => file.to_owned(),
    };
    let value = |value: f64| format_value(value, kind.unit);
    let mut lines = vec![
        format!("Function: {name}"),
        format!("File: {place}"),
        format!(
            "Whose code: {}",
            frame_origin(file, name, &found.frame_type).describe()
        ),
        format!(
            "Profile: {}, {} ({} samples)",
            kind.describe(),
            window_text(window),
            found.window_samples
        ),
        format!(
            "Self: {} of the window ({}) - time in the function's own code.",
            share(found.self_value),
            value(found.self_value)
        ),
        format!(
            "Total: {} ({}) - the function and everything it calls.",
            share(found.total_value),
            value(found.total_value)
        ),
        format!(
            "Own-code time: {} ({}) - the function and the library, runtime and system code it calls, down to the next function of the application's own: what a change to this function can win back.",
            share(found.own_value),
            value(found.own_value)
        ),
        format!("Samples through it: {}", found.sample_count),
    ];
    if let Some((window, before)) = before {
        let was = |value: f64| format_share(share_of(value, before.window_total));
        lines.push(format!(
            "Compared with {} ({} samples): own-code time {} -> {}, self {} -> {}, total {} -> {}.",
            window_text(*window),
            before.window_samples,
            was(before.own_value),
            share(found.own_value),
            was(before.self_value),
            share(found.self_value),
            was(before.total_value),
            share(found.total_value)
        ));
    }
    let chains = top_caller_chains(&found.callers, 5, 4);
    if !chains.is_empty() {
        lines.push("Called from (heaviest chains, direct caller first):".to_owned());
        lines.extend(
            chains
                .into_iter()
                .map(|(frames, value)| format!("- {}: {}", share(value), frames.join(" <- "))),
        );
    }
    let callees = top_callees(&found.callees, 8);
    if !callees.is_empty() {
        lines.push("Spends its time calling:".to_owned());
        lines.extend(
            callees.into_iter().map(|(function, whose, value)| {
                format!("- {}: {function} ({whose})", share(value))
            }),
        );
    }
    if !other_files.is_empty() {
        lines.push(format!(
            "A function of the same name also ran in: {}",
            other_files.join(", ")
        ));
    }
    if found.is_cut || before.is_some_and(|(_, before)| before.is_cut) {
        lines.push("The window held more distinct stacks than are read at once: the smallest ones are left out of these figures.".to_owned());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Value {
        // parse (own) calls JSON.parse (runtime, 60), a library that calls back into format
        // (own, 20), and itself spends 10.
        json!({
            "functionName": "", "fileName": "", "selfValue": 0, "totalValue": 80,
            "children": [
                { "functionName": "JSON.parse", "fileName": "node:internal/json", "selfValue": 60, "totalValue": 60, "children": [] },
                { "functionName": "map", "fileName": "/srv/node_modules/lodash/map.js", "selfValue": 0, "totalValue": 20, "children": [
                    { "functionName": "format", "fileName": "src/format.ts", "selfValue": 20, "totalValue": 20, "children": [] }
                ]}
            ]
        })
    }

    #[test]
    fn own_code_time_stops_at_the_next_function_of_the_applications_own() {
        let callees = Node::of(Some(&tree()));
        assert_eq!(own_code_value(10.0, 90.0, &callees), 70.0);
        // Never more than the function's total.
        assert_eq!(own_code_value(50.0, 90.0, &callees), 90.0);
    }

    #[test]
    fn callees_are_each_function_once_the_heaviest_first() {
        let callees = Node::of(Some(&tree()));
        let top: Vec<(String, f64)> = top_callees(&callees, 8)
            .into_iter()
            .map(|(function, _, value)| (function, value))
            .collect();
        assert_eq!(
            top,
            [
                ("JSON.parse (node:internal/json)".to_owned(), 60.0),
                ("map (/srv/node_modules/lodash/map.js)".to_owned(), 20.0),
                ("format (src/format.ts)".to_owned(), 20.0),
            ]
        );
        assert_eq!(
            top_caller_chains(&callees, 1, 4),
            [(vec!["JSON.parse (node:internal/json)".to_owned()], 60.0)]
        );
    }

    #[test]
    fn a_comparison_reads_as_long_before_a_change_as_after_it() -> Result<(), String> {
        let now = parse_date("2026-01-01T12:00:00Z").ok_or("now")?;
        let windows = |value: Value| {
            let values = value.as_object().cloned().unwrap_or_default();
            comparison_windows(&Args::new(&values, now))
                .map(|(before, after)| (window_text(before), window_text(after)))
                .map_err(|error| error.message)
        };
        assert_eq!(
            windows(json!({ "changeTime": "2026-01-01T11:30:00Z" }))?,
            (
                "2026-01-01T11:00:00.000Z to 2026-01-01T11:30:00.000Z".to_owned(),
                "2026-01-01T11:30:00.000Z to 2026-01-01T12:00:00.000Z".to_owned()
            )
        );
        assert_eq!(
            windows(json!({}))?,
            (
                "2026-01-01T10:00:00.000Z to 2026-01-01T11:00:00.000Z".to_owned(),
                "2026-01-01T11:00:00.000Z to 2026-01-01T12:00:00.000Z".to_owned()
            )
        );
        assert_eq!(
            windows(json!({ "changeTime": "2026-01-01T13:00:00Z" }))
                .err()
                .as_deref(),
            Some("changeTime must be in the past: there is nothing after it to compare yet.")
        );
        assert_eq!(points(3.24), "+3.2 points");
        assert_eq!(points(-0.75), "-0.8 points");
        Ok(())
    }
}

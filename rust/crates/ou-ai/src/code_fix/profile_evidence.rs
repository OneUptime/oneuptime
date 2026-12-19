//! What a continuous profile says about one function of a service, as evidence (Node's
//! `Server/Utils/Profile/ProfileEvidence`, with `Utils/Profiles/ProfileTypes` and
//! `ProfileHotspot`): the Profiler's "Fix with AI" and a profile added to a request in Code read
//! the same figures the same way.
//!
//! - Which kind of profile to read ([`resolve_kind`]): CPU time unless asked otherwise, in the
//!   one unit the window's data is in; the first kind there is when CPU time was the default and
//!   the window has none.
//! - One function's part of the window ([`read_function`]): its self, total and own-code time
//!   (the function with the library, runtime and system code it calls, down to the next
//!   function of the application's own: what a change to it can win back), who calls it and
//!   what it calls, and the same of a window it is compared with. With no file named, the file
//!   it takes the most time in, the others listed.
//! - The same, as text an engineer or a model reads ([`ProfileFunctionEvidence::to_text`]).
//!
//! Every read is the person's own, through [`TelemetryReads`]: held to the services their labels
//! and what they own let them read, as the Profiler's routes hold a request of theirs.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{DbError, InteractionProps};
use ou_telemetry::profile_frames::{frame_origin, FrameOrigin};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::code_task::telemetry::TelemetryReads;

/// The unit a profile's values are in (`ProfileValueUnit`), the one read first when two tie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Unit {
    /// Time.
    Nanoseconds,
    /// Memory.
    Bytes,
    /// Anything counted.
    Count,
}

/// What a profile measures (`ProfileCategory`), in the order a person is shown them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileCategory {
    /// CPU time.
    Cpu,
    /// Wall time.
    Wall,
    /// Memory in use.
    Memory,
    /// Memory allocations.
    Allocations,
    /// Time waiting on locks.
    Locks,
    /// Goroutines.
    Goroutines,
}

impl ProfileCategory {
    const ALL: [Self; 6] = [
        Self::Cpu,
        Self::Wall,
        Self::Memory,
        Self::Allocations,
        Self::Locks,
        Self::Goroutines,
    ];

    /// As the wire writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Wall => "wall",
            Self::Memory => "memory",
            Self::Allocations => "allocations",
            Self::Locks => "locks",
            Self::Goroutines => "goroutines",
        }
    }

    /// The kind its wire value names, or none (`isProfileCategory`).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|category| category.as_str() == value)
    }

    /// What it measures, in words (`getProfileCategoryNoun`).
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Cpu => "CPU time",
            Self::Wall => "wall time",
            Self::Memory => "memory in use",
            Self::Allocations => "memory allocations",
            Self::Locks => "time waiting on locks",
            Self::Goroutines => "goroutines",
        }
    }
}

/// What each raw profile type measures, and in which unit (`RAW_PROFILE_TYPES`).
const RAW_TYPES: [(&str, ProfileCategory, Unit); 22] = [
    ("cpu", ProfileCategory::Cpu, Unit::Nanoseconds),
    ("process_cpu", ProfileCategory::Cpu, Unit::Nanoseconds),
    ("cpu_time", ProfileCategory::Cpu, Unit::Nanoseconds),
    ("samples", ProfileCategory::Cpu, Unit::Count),
    ("wall", ProfileCategory::Wall, Unit::Nanoseconds),
    ("inuse_space", ProfileCategory::Memory, Unit::Bytes),
    ("heap", ProfileCategory::Memory, Unit::Bytes),
    ("space", ProfileCategory::Memory, Unit::Bytes),
    ("inuse_objects", ProfileCategory::Memory, Unit::Count),
    ("objects", ProfileCategory::Memory, Unit::Count),
    ("alloc_space", ProfileCategory::Allocations, Unit::Bytes),
    ("alloc_size", ProfileCategory::Allocations, Unit::Bytes),
    ("alloc_objects", ProfileCategory::Allocations, Unit::Count),
    ("alloc_samples", ProfileCategory::Allocations, Unit::Count),
    ("delay", ProfileCategory::Locks, Unit::Nanoseconds),
    ("lock_time", ProfileCategory::Locks, Unit::Nanoseconds),
    ("mutex", ProfileCategory::Locks, Unit::Nanoseconds),
    ("block", ProfileCategory::Locks, Unit::Nanoseconds),
    ("contention", ProfileCategory::Locks, Unit::Nanoseconds),
    ("contentions", ProfileCategory::Locks, Unit::Count),
    ("lock_count", ProfileCategory::Locks, Unit::Count),
    // `goroutines` as well: see `raw_type`.
    ("goroutine", ProfileCategory::Goroutines, Unit::Count),
];

fn raw_type(name: &str) -> Option<(ProfileCategory, Unit)> {
    let name = name.trim().to_lowercase();
    if name == "goroutines" {
        return Some((ProfileCategory::Goroutines, Unit::Count));
    }
    RAW_TYPES
        .iter()
        .find(|(raw, ..)| *raw == name)
        .map(|(_, category, unit)| (*category, *unit))
}

/// The unit a raw type's values are in: its own when it is known, else the one its rows declare
/// (`getProfileValueUnit`).
fn unit_of(name: &str, declared: Option<&str>) -> Unit {
    if let Some((_, unit)) = raw_type(name) {
        return unit;
    }
    match declared.unwrap_or_default().trim().to_lowercase().as_str() {
        "nanoseconds" | "nanosecond" | "ns" => Unit::Nanoseconds,
        "bytes" | "byte" => Unit::Bytes,
        _ => Unit::Count,
    }
}

/// The kind of profile read of a window (`ProfileKind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileKind {
    /// What was asked for: a kind ("cpu"), or one raw type by its name.
    pub selection: String,
    /// The kind read; none for a raw type of no kind.
    pub category: Option<ProfileCategory>,
    /// The raw types it is read as.
    pub types: Vec<String>,
    /// Their unit.
    pub unit: Unit,
    /// When CPU time was the default and the window had none, the kind read instead of it.
    pub instead_of: Option<ProfileCategory>,
}

impl ProfileKind {
    /// What it measures, in words (`describeKind`).
    pub fn describe(&self) -> String {
        self.category.map_or_else(
            || format!("the \"{}\" profile", self.selection),
            |category| category.noun().to_string(),
        )
    }

    /// Why this kind is read rather than CPU time, when it is (`kindNote`): "" otherwise.
    pub fn note(&self) -> String {
        self.instead_of.map_or_else(String::new, |category| {
            format!(
                " (no {} profiles in this window, so this reads {})",
                category.noun(),
                self.describe()
            )
        })
    }
}

fn text_at(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

/// A figure as the routes write it: a number, or one ClickHouse wrote as text.
fn number_at(row: &Map<String, Value>, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// The kinds with data among a window's profile types, in the order a person is shown them
/// (`getAvailableProfileCategories`): each in the unit most of its samples are in.
fn available(activity: &[Map<String, Value>]) -> Vec<(ProfileCategory, Vec<String>, Unit)> {
    ProfileCategory::ALL
        .into_iter()
        .filter_map(|category| {
            let mut units: Vec<(Unit, Vec<String>, f64)> = Vec::new();
            for row in activity {
                let name = text_at(row, "profileType")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let samples = number_at(row, "sampleCount");
                if samples <= 0.0 || raw_type(&name).map(|(of, _)| of) != Some(category) {
                    continue;
                }
                let unit = unit_of(&name, text_at(row, "unit").as_deref());
                match units.iter_mut().find(|(known, ..)| *known == unit) {
                    Some((_, types, total)) => {
                        if !types.contains(&name) {
                            types.push(name);
                        }
                        *total += samples;
                    }
                    None => units.push((unit, vec![name], samples)),
                }
            }
            let (unit, mut types, _) = units.into_iter().reduce(|best, next| {
                if next.2 > best.2 || (next.2 == best.2 && next.0 < best.0) {
                    next
                } else {
                    best
                }
            })?;
            types.sort_unstable();
            Some((category, types, unit))
        })
        .collect()
}

/// `resolveKind`: the kind of profile to read of a window whose profile types are `activity` -
/// the one asked for, a kind or a raw type by its name, or CPU time; the first kind there is when
/// none was asked for and the window has no CPU time. None when there is nothing to read.
pub fn resolve_kind(activity: &[Map<String, Value>], asked: Option<&str>) -> Option<ProfileKind> {
    let asked = asked.map(str::trim).filter(|asked| !asked.is_empty());
    let selection = asked.unwrap_or("cpu");
    let lower = selection.to_lowercase();
    if let Some(category) = ProfileCategory::ALL
        .into_iter()
        .find(|of| of.as_str() == lower)
    {
        let available = available(activity);
        let kind =
            |(found, types, unit): &(ProfileCategory, Vec<String>, Unit), instead_of| ProfileKind {
                selection: found.as_str().to_string(),
                category: Some(*found),
                types: types.clone(),
                unit: *unit,
                instead_of,
            };
        return match available.iter().find(|(found, ..)| *found == category) {
            Some(found) => Some(kind(found, None)),
            None if asked.is_none() => available.first().map(|found| kind(found, Some(category))),
            None => None,
        };
    }
    if lower == "other" {
        return None;
    }
    let row = activity
        .iter()
        .find(|row| text_at(row, "profileType").as_deref() == Some(selection))?;
    Some(ProfileKind {
        selection: selection.to_string(),
        category: raw_type(selection).map(|(category, _)| category),
        types: vec![selection.to_string()],
        unit: unit_of(selection, text_at(row, "unit").as_deref()),
        instead_of: None,
    })
}

/// How much of a window `value` is, 0 to 100 (`getShareOfWindow`).
pub fn share_of(value: f64, window_total: f64) -> f64 {
    if value.is_finite() && window_total.is_finite() && window_total > 0.0 {
        value.max(0.0) / window_total * 100.0
    } else {
        0.0
    }
}

/// A share of a window as a person reads it (`formatProfileShare`): `41%`, `3.2%`.
pub fn format_share(percent: f64) -> String {
    if !percent.is_finite() {
        "-".to_string()
    } else if percent <= 0.0 {
        "0%".to_string()
    } else if percent < 0.1 {
        "<0.1%".to_string()
    } else if percent < 10.0 {
        format!("{percent:.1}%")
    } else {
        format!("{}%", (percent + 0.5).floor())
    }
}

/// A whole number with a comma at each thousand, as `toLocaleString("en-US")` writes it.
pub fn with_commas(number: f64) -> String {
    let digits = format!("{:.0}", number.max(0.0));
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A value of a profile as a person reads it (`formatProfileValue`): `4.2 s`, `12.5 MB`, `3K`.
pub fn format_value(value: f64, unit: Unit) -> String {
    const TIME: [(&str, f64); 6] = [
        (" ns", 1.0),
        (" \u{b5}s", 1e3),
        (" ms", 1e6),
        (" s", 1e9),
        (" min", 6e10),
        (" h", 3.6e12),
    ];
    const BYTES: [(&str, f64); 5] = [
        (" B", 1.0),
        (" KB", 1_024.0),
        (" MB", 1_048_576.0),
        (" GB", 1_073_741_824.0),
        (" TB", 1_099_511_627_776.0),
    ];
    const COUNT: [(&str, f64); 4] = [("", 1.0), ("K", 1e3), ("M", 1e6), ("B", 1e9)];
    let steps: &[(&str, f64)] = match unit {
        Unit::Nanoseconds => &TIME,
        Unit::Bytes => &BYTES,
        Unit::Count => &COUNT,
    };
    let value = if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    };
    // A step holds its figure while it reads under 1,000 once rounded.
    let at = steps
        .iter()
        .position(|(_, size)| value / size < 999.5)
        .unwrap_or(steps.len() - 1);
    let (suffix, size) = steps[at];
    let amount = value / size;
    let figure = if at == 0 || amount >= 99.5 {
        with_commas((amount + 0.5).floor())
    } else {
        // `toFixed`, then `String(Number(...))`: no zeros after it.
        let fixed = if amount >= 9.95 {
            format!("{amount:.1}")
        } else {
            format!("{amount:.2}")
        };
        format!("{}", fixed.parse::<f64>().unwrap_or(amount))
    };
    format!("{figure}{suffix}")
}

/// A frame of the profile's trees.
#[derive(Debug, Clone, Default)]
struct Function {
    name: String,
    file: String,
    frame_type: String,
}

impl Function {
    fn of(row: &Map<String, Value>) -> Self {
        Self {
            name: text_at(row, "functionName").unwrap_or_default(),
            file: text_at(row, "fileName").unwrap_or_default(),
            frame_type: text_at(row, "frameType").unwrap_or_default(),
        }
    }

    fn origin(&self) -> FrameOrigin {
        frame_origin(&self.file, &self.name, &self.frame_type)
    }

    /// Its name, and its file when the profile has one (`describeFrame`).
    fn describe(&self) -> String {
        let name = if self.name.is_empty() {
            "(anonymous)"
        } else {
            &self.name
        };
        if self.file.is_empty() {
            name.to_string()
        } else {
            format!("{name} ({})", self.file)
        }
    }
}

/// A node of the trees a focused function is answered with (`ProfileTreeNode`).
#[derive(Debug, Clone, Default)]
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
            self_value: number_at(&row, "selfValue"),
            total_value: number_at(&row, "totalValue"),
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

/// `getOwnCodeValue`: the time in the focused function and in other code it calls, down to the
/// next function of the application's own.
fn own_code_value(self_value: f64, total_value: f64, callees: &Node) -> f64 {
    let below: f64 = callees.children.iter().map(Node::without_own_code).sum();
    (self_value.max(0.0) + below).min(total_value.max(0.0))
}

/// `getTopCallees`: what a function spends its time calling, heaviest first, each once.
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

/// `getTopCallerChains`: the heaviest chains that call a function, its direct caller first.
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

/// A window of a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileWindow {
    /// Its start.
    pub start: DateTime<Utc>,
    /// Its end.
    pub end: DateTime<Utc>,
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A function's figures in one window.
#[derive(Debug, Clone, Default)]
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

impl Focus {
    fn of(answer: &Value) -> Self {
        let row = answer.as_object().cloned().unwrap_or_default();
        let callees = Node::of(row.get("callees"));
        let (self_value, total_value) =
            (number_at(&row, "selfValue"), number_at(&row, "totalValue"));
        Self {
            line: number_at(&row, "lineNumber"),
            self_value,
            total_value,
            own_value: own_code_value(self_value, total_value, &callees),
            sample_count: number_at(&row, "sampleCount"),
            window_total: number_at(&row, "windowTotal"),
            window_samples: number_at(&row, "windowSampleCount"),
            frame_type: callees.function.frame_type.clone(),
            callers: Node::of(row.get("callers")),
            callees,
            is_cut: row.get("truncated").and_then(Value::as_bool) == Some(true),
        }
    }
}

/// A function's own-code share of a window, as a production check measures it
/// (`ProfileFixWatch.measureFunction`): 0 when it took no time there, with the window's samples
/// and the function's own.
pub(crate) fn focus_share(answer: &Value) -> (f64, f64, f64) {
    let focus = Focus::of(answer);
    let own = if focus.total_value > 0.0 {
        focus.own_value
    } else {
        0.0
    };
    (
        share_of(own, focus.window_total),
        focus.window_samples,
        focus.sample_count,
    )
}

/// The same function's figures in the window it is compared with.
#[derive(Debug, Clone)]
pub struct BeforeEvidence {
    /// The window.
    pub window: ProfileWindow,
    /// Self time, 0 to 100 of the window.
    pub self_share: f64,
    /// Total time.
    pub total_share: f64,
    /// Own-code time.
    pub own_share: f64,
    /// Samples through it.
    pub sample_count: f64,
    /// Samples in the window.
    pub window_sample_count: f64,
}

/// One function's part of a window (`ProfileFunctionEvidence`).
#[derive(Debug, Clone)]
pub struct ProfileFunctionEvidence {
    /// The function.
    pub function_name: String,
    /// Its file, as the profile shows it ("" for a bare frame): the one asked for, or the one it
    /// takes the most time in.
    pub file_name: String,
    /// Other files a function of this name ran in, when no file was asked for.
    pub other_files: Vec<String>,
    /// Its hottest line.
    pub line_number: f64,
    /// Whose code it is.
    pub origin: FrameOrigin,
    /// The kind of profile read.
    pub kind: ProfileKind,
    /// The window.
    pub window: ProfileWindow,
    /// Samples through it.
    pub sample_count: f64,
    /// Samples in the window.
    pub window_sample_count: f64,
    /// Self time, 0 to 100 of the window.
    pub self_share: f64,
    /// Total time.
    pub total_share: f64,
    /// Own-code time.
    pub own_share: f64,
    /// The window it is compared with, when there is one.
    pub before: Option<BeforeEvidence>,
    focus: Focus,
    before_focus: Option<Focus>,
}

/// A function next to the one read, and the time that went through it (`ProfileCallee`, and a
/// `ProfileCallChain`'s first frame).
#[derive(Debug, Clone, PartialEq)]
pub struct Neighbour {
    /// Its name, as the profile shows it.
    pub function_name: String,
    /// Its file, as the profile shows it ("" for a bare frame).
    pub file_name: String,
    /// The time through it, in the profile's unit.
    pub value: f64,
}

impl ProfileFunctionEvidence {
    /// All of the window's time, in the profile's unit (`windowTotal`).
    pub fn window_total(&self) -> f64 {
        self.focus.window_total
    }

    /// The direct callers of the heaviest caller chains, at most `limit`, with each chain's time
    /// (`getTopCallerChains`' chains, read by their first frame).
    pub fn top_callers(&self, limit: usize) -> Vec<Neighbour> {
        self.focus
            .callers
            .heaviest()
            .into_iter()
            .take(limit)
            .map(|first| Neighbour {
                function_name: first.function.name.clone(),
                file_name: first.function.file.clone(),
                value: first.total_value,
            })
            .collect()
    }

    /// What the function spends its time calling, heaviest first, each once, at most `limit`
    /// (`getTopCallees`).
    pub fn top_callees(&self, limit: usize) -> Vec<Neighbour> {
        type Key<'a> = (&'a str, &'a str);
        fn walk<'a>(node: &'a Node, path: &mut Vec<Key<'a>>, found: &mut Vec<(Key<'a>, f64)>) {
            for child in &node.children {
                let key = (child.function.name.as_str(), child.function.file.as_str());
                // Met again lower in the same chain, it is counted with its first occurrence.
                if !path.contains(&key) {
                    match found.iter_mut().find(|(known, _)| *known == key) {
                        Some((_, value)) => *value += child.total_value,
                        None => found.push((key, child.total_value)),
                    }
                }
                path.push(key);
                walk(child, path, found);
                path.pop();
            }
        }
        let mut found = Vec::new();
        walk(&self.focus.callees, &mut Vec::new(), &mut found);
        found.sort_by(|a, b| b.1.total_cmp(&a.1));
        found
            .into_iter()
            .take(limit)
            .map(|((function_name, file_name), value)| Neighbour {
                function_name: function_name.to_string(),
                file_name: file_name.to_string(),
                value,
            })
            .collect()
    }

    /// The evidence as text an engineer or a model reads (`toText`).
    pub fn to_text(&self) -> String {
        let found = &self.focus;
        let share = |value: f64| format_share(share_of(value, found.window_total));
        let value = |value: f64| format_value(value, self.kind.unit);
        let place = match (self.file_name.is_empty(), self.line_number > 0.0) {
            (true, _) => "(no file recorded)".to_string(),
            (false, true) => format!("{}:{}", self.file_name, self.line_number),
            (false, false) => self.file_name.clone(),
        };
        let name = if self.function_name.is_empty() {
            "(anonymous)"
        } else {
            &self.function_name
        };
        let mut lines = vec![
            format!("Function: {name}"),
            format!("File: {place}"),
            format!("Whose code: {}", self.origin.describe()),
            format!(
                "Profile: {}, {} to {} ({} samples)",
                self.kind.describe(),
                iso(self.window.start),
                iso(self.window.end),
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
        if let Some(before) = &self.before {
            lines.push(format!(
                "Compared with {} to {} ({} samples): own-code time {} -> {}, self {} -> {}, total {} -> {}.",
                iso(before.window.start),
                iso(before.window.end),
                before.window_sample_count,
                format_share(before.own_share),
                format_share(self.own_share),
                format_share(before.self_share),
                format_share(self.self_share),
                format_share(before.total_share),
                format_share(self.total_share)
            ));
        }
        let chains = top_caller_chains(&found.callers, 5, 4);
        if !chains.is_empty() {
            lines.push("Called from (heaviest chains, direct caller first):".to_string());
            lines.extend(
                chains
                    .into_iter()
                    .map(|(frames, value)| format!("- {}: {}", share(value), frames.join(" <- "))),
            );
        }
        let callees = top_callees(&found.callees, 8);
        if !callees.is_empty() {
            lines.push("Spends its time calling:".to_string());
            lines.extend(callees.into_iter().map(|(function, whose, value)| {
                format!("- {}: {function} ({whose})", share(value))
            }));
        }
        if !self.other_files.is_empty() {
            lines.push(format!(
                "A function of the same name also ran in: {}",
                self.other_files.join(", ")
            ));
        }
        let is_cut = found.is_cut
            || self
                .before_focus
                .as_ref()
                .is_some_and(|before| before.is_cut);
        if is_cut {
            lines.push("The window held more distinct stacks than are read at once: the smallest ones are left out of these figures.".to_string());
        }
        lines.join("\n")
    }
}

/// What a function's profile is read for: the service, the function and its file, the kind
/// asked for and the window, and the window it is compared with.
#[derive(Debug, Clone)]
pub struct ProfileFunctionAsk<'a> {
    /// The service (or host, or cluster) whose profiles are read.
    pub service_id: Uuid,
    /// The function.
    pub function_name: &'a str,
    /// Its file, as the profile shows it ("" for a bare frame); none for the file it takes the
    /// most time in.
    pub file_name: Option<&'a str>,
    /// A kind ("cpu", "memory", ...) or one raw type: CPU time by default.
    pub profile_type: Option<&'a str>,
    /// The window.
    pub window: ProfileWindow,
    /// The window it is compared with.
    pub before_window: Option<ProfileWindow>,
}

fn scope(service_id: Uuid, window: ProfileWindow) -> Map<String, Value> {
    Map::from_iter([
        ("serviceIds".to_string(), json!([service_id.to_string()])),
        ("startTime".to_string(), json!(iso(window.start))),
        ("endTime".to_string(), json!(iso(window.end))),
    ])
}

/// How many other files a function of the same name is listed in.
const OTHER_FILES: usize = 5;

/// The most functions a function's file is looked for among.
const FUNCTION_LIST_LIMIT: u64 = 1000;

/// `readEvidence`'s reads: the kind, the function's file when none is asked for, then the
/// function's part of the window - and of the window it is compared with - as `props` may read
/// them. None when the window holds no profile of the kind, or the function took no time there.
pub async fn read_function(
    telemetry: &dyn TelemetryReads,
    props: &InteractionProps,
    project_id: Uuid,
    ask: &ProfileFunctionAsk<'_>,
) -> Result<Option<ProfileFunctionEvidence>, DbError> {
    let types = telemetry
        .profile_types(
            props,
            project_id,
            &Value::Object(scope(ask.service_id, ask.window)),
        )
        .await?;
    let activity: Vec<Map<String, Value>> = types
        .get("profileTypes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .cloned()
        .collect();
    let Some(kind) = resolve_kind(&activity, ask.profile_type) else {
        return Ok(None);
    };
    // With no file named: the one the function takes the most time in, the others listed.
    let (file_name, other_files) = match ask.file_name {
        Some(file) => (file.to_string(), Vec::new()),
        None => {
            let mut body = scope(ask.service_id, ask.window);
            body.insert("profileTypes".to_string(), json!(kind.types));
            body.insert("limit".to_string(), json!(FUNCTION_LIST_LIMIT));
            body.insert("sortBy".to_string(), json!("totalValue"));
            let list = telemetry
                .function_list(props, project_id, &Value::Object(body))
                .await?;
            let mut files = list
                .get("functions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .filter(|row| text_at(row, "functionName").as_deref() == Some(ask.function_name))
                .map(|row| text_at(row, "fileName").unwrap_or_default());
            let Some(first) = files.next() else {
                return Ok(None);
            };
            (first, files.take(OTHER_FILES).collect())
        }
    };
    let focus_of = |window: ProfileWindow| {
        let mut body = scope(ask.service_id, window);
        body.insert("functionName".to_string(), json!(ask.function_name));
        body.insert("fileName".to_string(), json!(file_name));
        body.insert("profileTypes".to_string(), json!(kind.types));
        Value::Object(body)
    };
    let found = Focus::of(
        &telemetry
            .function_focus(props, project_id, &focus_of(ask.window))
            .await?,
    );
    if found.total_value <= 0.0 {
        return Ok(None);
    }
    let before_focus = match ask.before_window {
        Some(window) => Some((
            window,
            Focus::of(
                &telemetry
                    .function_focus(props, project_id, &focus_of(window))
                    .await?,
            ),
        )),
        None => None,
    };
    Ok(Some(ProfileFunctionEvidence {
        function_name: ask.function_name.to_string(),
        line_number: found.line,
        origin: frame_origin(&file_name, ask.function_name, &found.frame_type),
        file_name,
        other_files,
        kind,
        window: ask.window,
        sample_count: found.sample_count,
        window_sample_count: found.window_samples,
        self_share: share_of(found.self_value, found.window_total),
        total_share: share_of(found.total_value, found.window_total),
        own_share: share_of(found.own_value, found.window_total),
        before: before_focus
            .as_ref()
            .map(|(window, before)| BeforeEvidence {
                window: *window,
                self_share: share_of(before.self_value, before.window_total),
                total_share: share_of(before.total_value, before.window_total),
                own_share: share_of(before.own_value, before.window_total),
                sample_count: before.sample_count,
                window_sample_count: before.window_samples,
            }),
        focus: found,
        before_focus: before_focus.map(|(_, before)| before),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activity(types: &[(&str, &str, i64)]) -> Vec<Map<String, Value>> {
        types
            .iter()
            .filter_map(|(name, unit, samples)| {
                json!({ "profileType": name, "unit": unit, "sampleCount": samples })
                    .as_object()
                    .cloned()
            })
            .collect()
    }

    #[test]
    fn the_kind_asked_for_is_read_by_the_types_the_window_has() {
        let window = activity(&[
            ("process_cpu", "nanoseconds", 400),
            ("cpu", "nanoseconds", 200),
            ("heap", "bytes", 10),
            ("custom_latency", "ns", 5),
        ]);
        let cpu = resolve_kind(&window, None);
        assert_eq!(
            cpu.map(|kind| (kind.types, kind.unit)),
            Some((
                vec!["cpu".to_string(), "process_cpu".to_string()],
                Unit::Nanoseconds
            ))
        );
        assert_eq!(
            resolve_kind(&window, Some("memory")).map(|kind| kind.describe()),
            Some("memory in use".to_string())
        );
        assert_eq!(resolve_kind(&window, Some("locks")), None);
        assert_eq!(
            resolve_kind(&window, Some("custom_latency")).map(|kind| kind.describe()),
            Some("the \"custom_latency\" profile".to_string())
        );
        assert_eq!(cpu_note(&window), "");
        let instead = resolve_kind(&activity(&[("heap", "bytes", 10)]), None);
        assert_eq!(
            instead.as_ref().and_then(|kind| kind.instead_of),
            Some(ProfileCategory::Cpu)
        );
        assert_eq!(
            cpu_note(&activity(&[("heap", "bytes", 10)])),
            " (no CPU time profiles in this window, so this reads memory in use)"
        );
        // Asked for by name, a kind the window has none of is not read as another.
        assert_eq!(
            resolve_kind(&activity(&[("heap", "bytes", 10)]), Some("cpu")),
            None
        );
        assert_eq!(resolve_kind(&[], None), None);
    }

    fn cpu_note(window: &[Map<String, Value>]) -> String {
        resolve_kind(window, None)
            .map(|kind| kind.note())
            .unwrap_or_default()
    }

    #[test]
    fn a_functions_own_code_time_stops_at_the_next_function_of_its_own() {
        // parse (own) calls JSON.parse (runtime, 60) and a library that calls back into
        // format (own, 20); it spends 10 itself.
        let answer = json!({
            "lineNumber": 12, "selfValue": 10, "totalValue": 100, "sampleCount": 40,
            "windowTotal": 400, "windowSampleCount": 160,
            "callees": {
                "functionName": "parse", "fileName": "src/parse.ts", "selfValue": 10, "totalValue": 100,
                "children": [
                    { "functionName": "JSON.parse", "fileName": "node:internal/json", "selfValue": 60, "totalValue": 60, "children": [] },
                    { "functionName": "lib", "fileName": "/app/node_modules/x/index.js", "selfValue": 5, "totalValue": 30,
                      "children": [{ "functionName": "format", "fileName": "src/format.ts", "selfValue": 25, "totalValue": 25, "children": [] }] },
                ],
            },
            "callers": { "children": [{ "functionName": "handler", "fileName": "src/handler.ts", "selfValue": 0, "totalValue": 100, "children": [] }] },
        });
        let focus = Focus::of(&answer);
        assert_eq!(focus.own_value, 75.0);
        assert_eq!(
            format_share(share_of(focus.own_value, focus.window_total)),
            "19%"
        );
        let callees = top_callees(&focus.callees, 8);
        assert_eq!(callees[0].0, "JSON.parse (node:internal/json)");
        assert_eq!(callees[0].1, "the language runtime");
        let chains = top_caller_chains(&focus.callers, 5, 4);
        assert_eq!(
            chains,
            vec![(vec!["handler (src/handler.ts)".to_string()], 100.0)]
        );
    }

    #[test]
    fn values_and_shares_read_as_a_person_writes_them() {
        for (value, unit, wanted) in [
            (0.0, Unit::Nanoseconds, "0 ns"),
            (4_200_000_000.0, Unit::Nanoseconds, "4.2 s"),
            (13_107_200.0, Unit::Bytes, "12.5 MB"),
            (123_456.0, Unit::Count, "123K"),
        ] {
            assert_eq!(format_value(value, unit), wanted);
        }
        assert_eq!(format_share(41.4), "41%");
        assert_eq!(format_share(0.04), "<0.1%");
        assert_eq!(with_commas(1_234_567.0), "1,234,567");
    }
}

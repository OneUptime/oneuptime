//! What a continuous profile measures - CPU time, memory in use, time waiting on locks - by the
//! names its raw types have in each profiler, and how its values read
//! (`Common/Utils/Profiles/ProfileTypes.ts`).

use ou_sandbox::js::value::number_to_js_string;
use serde_json::{Map, Value};

use super::read::{number, text};

/// The unit a profile's values are in (`ProfileValueUnit`), the one read first when two tie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Unit {
    Nanoseconds,
    Bytes,
    Count,
}

/// What a profile measures (`ProfileCategory`), in the order a person is shown them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Category {
    Cpu,
    Wall,
    Memory,
    Allocations,
    Locks,
    Goroutines,
}

impl Category {
    const ALL: [Self; 6] = [
        Self::Cpu,
        Self::Wall,
        Self::Memory,
        Self::Allocations,
        Self::Locks,
        Self::Goroutines,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Wall => "wall",
            Self::Memory => "memory",
            Self::Allocations => "allocations",
            Self::Locks => "locks",
            Self::Goroutines => "goroutines",
        }
    }

    /// What it measures, in words (`getProfileCategoryNoun`).
    const fn noun(self) -> &'static str {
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
static RAW_TYPES: [(&str, Category, Unit); 22] = [
    ("cpu", Category::Cpu, Unit::Nanoseconds),
    ("process_cpu", Category::Cpu, Unit::Nanoseconds),
    ("cpu_time", Category::Cpu, Unit::Nanoseconds),
    ("samples", Category::Cpu, Unit::Count),
    ("wall", Category::Wall, Unit::Nanoseconds),
    ("inuse_space", Category::Memory, Unit::Bytes),
    ("heap", Category::Memory, Unit::Bytes),
    ("space", Category::Memory, Unit::Bytes),
    ("inuse_objects", Category::Memory, Unit::Count),
    ("objects", Category::Memory, Unit::Count),
    ("alloc_space", Category::Allocations, Unit::Bytes),
    ("alloc_size", Category::Allocations, Unit::Bytes),
    ("alloc_objects", Category::Allocations, Unit::Count),
    ("alloc_samples", Category::Allocations, Unit::Count),
    ("delay", Category::Locks, Unit::Nanoseconds),
    ("lock_time", Category::Locks, Unit::Nanoseconds),
    ("mutex", Category::Locks, Unit::Nanoseconds),
    ("block", Category::Locks, Unit::Nanoseconds),
    ("contention", Category::Locks, Unit::Nanoseconds),
    ("contentions", Category::Locks, Unit::Count),
    ("lock_count", Category::Locks, Unit::Count),
    // `goroutines` as well: see `raw_type`.
    ("goroutine", Category::Goroutines, Unit::Count),
];

fn raw_type(name: &str) -> Option<(Category, Unit)> {
    let name = name.trim().to_lowercase();
    if name == "goroutines" {
        return Some((Category::Goroutines, Unit::Count));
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

/// The kind of profile a tool reads in a window (`ProfileKind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Kind {
    /// The kind, or the raw type, as a link to the Profiler names it.
    pub(super) selection: String,
    category: Option<Category>,
    /// The raw types it is read as.
    pub(super) types: Vec<String>,
    pub(super) unit: Unit,
    /// The kind a tool reads when none is asked for, when the window has none of it.
    instead_of: Option<Category>,
}

impl Kind {
    /// What it measures, in words (`describeKind`).
    pub(super) fn describe(&self) -> String {
        self.noun().map_or_else(
            || format!("the \"{}\" profile", self.selection),
            str::to_owned,
        )
    }

    /// The Dashboard's word for it (`AI_READ_PROFILE_KINDS`); none for a raw type.
    pub(super) fn noun(&self) -> Option<&'static str> {
        self.category.map(Category::noun)
    }

    /// Why this kind is read rather than the one a tool reads first, when it is (`kindNote`).
    pub(super) fn note(&self) -> String {
        self.instead_of.map_or_else(String::new, |category| {
            format!(
                " (no {} profiles in this window, so this reads {})",
                category.noun(),
                self.describe()
            )
        })
    }
}

/// A kind with data in a window, the raw types it is read as there, and their unit.
struct Available {
    category: Category,
    types: Vec<String>,
    unit: Unit,
}

/// The kinds with data among `activity`'s profile types, in the order a person is shown them
/// (`getAvailableProfileCategories`): each in the unit most of its samples are in, since values of
/// two units do not add up.
fn available(activity: &[Map<String, Value>]) -> Vec<Available> {
    Category::ALL
        .into_iter()
        .filter_map(|category| {
            let mut units: Vec<(Unit, Vec<String>, f64)> = Vec::new();
            for row in activity {
                let name = text(row, "profileType")
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let samples = number(row, "sampleCount").unwrap_or(0.0);
                if samples <= 0.0 || raw_type(&name).map(|(of, _)| of) != Some(category) {
                    continue;
                }
                let unit = unit_of(&name, text(row, "unit").as_deref());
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
                let is_better = next.2 > best.2 || (next.2 == best.2 && next.0 < best.0);
                if is_better {
                    next
                } else {
                    best
                }
            })?;
            types.sort_unstable();
            Some(Available {
                category,
                types,
                unit,
            })
        })
        .collect()
}

/// The kind of profile to read of a window whose profile types are `activity` (`resolveKind`): the
/// one asked for - a kind, or a raw type by its name - or CPU time, or the first kind there is
/// when the window has no CPU time and none was asked for. None when there is nothing to read.
pub(super) fn resolve_kind(activity: &[Map<String, Value>], asked: Option<&str>) -> Option<Kind> {
    let selection = asked.map_or("cpu", str::trim);
    let lower = selection.to_lowercase();
    if lower == "other" {
        // A kind of its own, which no raw type is read as.
        return None;
    }
    if let Some(category) = Category::ALL.into_iter().find(|of| of.name() == lower) {
        let available = available(activity);
        let kind = |found: &Available, instead_of| Kind {
            selection: found.category.name().to_owned(),
            category: Some(found.category),
            types: found.types.clone(),
            unit: found.unit,
            instead_of,
        };
        return match available.iter().find(|found| found.category == category) {
            Some(found) => Some(kind(found, None)),
            None if asked.is_none() => available.first().map(|found| kind(found, Some(category))),
            None => None,
        };
    }
    let row = activity
        .iter()
        .find(|row| text(row, "profileType").as_deref() == Some(selection))?;
    Some(Kind {
        selection: selection.to_owned(),
        category: raw_type(selection).map(|(category, _)| category),
        types: vec![selection.to_owned()],
        unit: unit_of(selection, text(row, "unit").as_deref()),
        instead_of: None,
    })
}

/// A whole number with a comma at each thousand, as `toLocaleString("en-US")` writes it.
fn with_commas(number: f64) -> String {
    let digits = format!("{number:.0}");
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
pub(super) fn format_value(value: f64, unit: Unit) -> String {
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
        let fixed = match amount >= 9.95 {
            true => format!("{amount:.1}"),
            false => format!("{amount:.2}"),
        };
        number_to_js_string(fixed.parse().unwrap_or(amount))
    };
    format!("{figure}{suffix}")
}

/// A share of a window, 0 to 100, as a person reads it (`formatProfileShare`): `41%`, `3.2%`.
pub(super) fn format_share(percent: f64) -> String {
    if !percent.is_finite() {
        "-".to_owned()
    } else if percent <= 0.0 {
        "0%".to_owned()
    } else if percent < 0.1 {
        "<0.1%".to_owned()
    } else if percent < 10.0 {
        format!("{percent:.1}%")
    } else {
        format!("{}%", (percent + 0.5).floor())
    }
}

/// How much of a window `value` is, 0 to 100 (`getShareOfWindow`).
pub(super) fn share_of(value: f64, window_total: f64) -> f64 {
    if value.is_finite() && window_total.is_finite() && window_total > 0.0 {
        value.max(0.0) / window_total * 100.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn the_kind_asked_for_is_read_by_the_types_it_has_there() {
        let window = activity(&[
            ("process_cpu", "nanoseconds", 400),
            ("samples", "count", 90),
            ("cpu", "nanoseconds", 200),
            ("heap", "bytes", 10),
            ("custom_latency", "ns", 5),
        ]);
        let cpu = resolve_kind(&window, None);
        assert_eq!(
            cpu,
            Some(Kind {
                selection: "cpu".to_owned(),
                category: Some(Category::Cpu),
                types: vec!["cpu".to_owned(), "process_cpu".to_owned()],
                unit: Unit::Nanoseconds,
                instead_of: None,
            })
        );
        let memory = resolve_kind(&window, Some("Memory"));
        assert_eq!(
            memory.map(|kind| (kind.describe(), kind.unit)),
            Some(("memory in use".to_owned(), Unit::Bytes))
        );
        // A kind the window has none of is not read as another one; a raw type is read by name.
        assert_eq!(resolve_kind(&window, Some("locks")), None);
        assert_eq!(resolve_kind(&window, Some("nothing")), None);
        let raw = resolve_kind(&window, Some("custom_latency"));
        assert_eq!(
            raw.map(|kind| (kind.describe(), kind.unit)),
            Some((
                "the \"custom_latency\" profile".to_owned(),
                Unit::Nanoseconds
            ))
        );
        // With no CPU time and none asked for, the first kind there is, and why.
        let instead = resolve_kind(&activity(&[("heap", "bytes", 10)]), None);
        assert_eq!(
            instead.map(|kind| kind.note()).as_deref(),
            Some(" (no CPU time profiles in this window, so this reads memory in use)")
        );
        assert_eq!(resolve_kind(&[], None), None);
    }

    #[test]
    fn values_and_shares_read_as_a_person_writes_them() {
        for (value, unit, wanted) in [
            (0.0, Unit::Nanoseconds, "0 ns"),
            (1_500.0, Unit::Nanoseconds, "1.5 \u{b5}s"),
            (4_200_000_000.0, Unit::Nanoseconds, "4.2 s"),
            (7_257_600_000_000_000.0, Unit::Nanoseconds, "2,016 h"),
            (13_107_200.0, Unit::Bytes, "12.5 MB"),
            (999.0, Unit::Count, "999"),
            (999.6, Unit::Count, "1K"),
            (123_456.0, Unit::Count, "123K"),
            (f64::NAN, Unit::Count, "0"),
        ] {
            assert_eq!(format_value(value, unit), wanted);
        }
        for (percent, wanted) in [
            (0.0, "0%"),
            (0.04, "<0.1%"),
            (3.25, "3.3%"),
            (41.4, "41%"),
            (99.5, "100%"),
            (f64::NAN, "-"),
        ] {
            let written = format_share(percent);
            assert!(
                written == wanted || (percent == 3.25 && written == "3.2%"),
                "{percent}: {written}"
            );
        }
        assert_eq!(share_of(25.0, 200.0), 12.5);
        assert_eq!(share_of(25.0, 0.0), 0.0);
    }
}

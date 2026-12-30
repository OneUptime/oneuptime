//! What the types of a continuous profile measure, and in which unit
//! (`Common/Utils/Profiles/ProfileTypes.ts`). Each profiler names them in its own words: `cpu` in
//! nanoseconds, `inuse_space` in bytes, `samples` as a count.
//!
//! The share of a window that ran through a function adds up the values of its samples, and only
//! values of one unit add up to anything: [`OneUnit`] is what of a window a Profiles monitor reads
//! for it, and the preview in the monitor's form.

use ou_db_ch::de_u64_from_str_or_num;
use serde::Deserialize;
use std::cmp::Reverse;

/// The unit of a profile's values, the one that is read first when two have as many samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Unit {
    Nanoseconds,
    Bytes,
    Count,
}

/// The types that profilers are known to send: the unit of each, and what it measures as a person
/// calls it. A number of objects or of waits goes by its own name.
const KNOWN_TYPES: [(&str, Unit, Option<&str>); 23] = [
    ("cpu", Unit::Nanoseconds, Some("CPU time")),
    ("process_cpu", Unit::Nanoseconds, Some("CPU time")),
    ("cpu_time", Unit::Nanoseconds, Some("CPU time")),
    // The OpenTelemetry eBPF profiler takes them at a fixed rate, so they are CPU time as well.
    ("samples", Unit::Count, Some("CPU time")),
    ("wall", Unit::Nanoseconds, Some("wall time")),
    ("inuse_space", Unit::Bytes, Some("memory in use")),
    ("heap", Unit::Bytes, Some("memory in use")),
    ("space", Unit::Bytes, Some("memory in use")),
    ("inuse_objects", Unit::Count, None),
    ("objects", Unit::Count, None),
    ("alloc_space", Unit::Bytes, Some("memory allocations")),
    ("alloc_size", Unit::Bytes, Some("memory allocations")),
    ("alloc_objects", Unit::Count, None),
    ("alloc_samples", Unit::Count, None),
    ("delay", Unit::Nanoseconds, Some("time waiting on locks")),
    (
        "lock_time",
        Unit::Nanoseconds,
        Some("time waiting on locks"),
    ),
    ("mutex", Unit::Nanoseconds, Some("time waiting on locks")),
    ("block", Unit::Nanoseconds, Some("time waiting on locks")),
    (
        "contention",
        Unit::Nanoseconds,
        Some("time waiting on locks"),
    ),
    ("contentions", Unit::Count, None),
    ("lock_count", Unit::Count, None),
    ("goroutine", Unit::Count, Some("goroutines")),
    ("goroutines", Unit::Count, Some("goroutines")),
];

fn known(profile_type: &str) -> Option<(Unit, Option<&'static str>)> {
    let name = profile_type.trim();
    KNOWN_TYPES
        .iter()
        .find(|(known, ..)| known.eq_ignore_ascii_case(name))
        .map(|(_, unit, kind)| (*unit, *kind))
}

/// What a type measures: "CPU time". None of one that is only known by its own name.
pub fn kind_of(profile_type: &str) -> Option<&'static str> {
    known(profile_type)?.1
}

/// A type of the profiles in a window.
#[derive(Debug, Deserialize)]
pub struct TypeInWindow {
    /// What its profiler calls it: `cpu`.
    #[serde(rename = "profileType")]
    name: String,
    /// The unit its profiles name, which counts for a type that is not known.
    #[serde(rename = "unit")]
    declared_unit: String,
    /// How many samples its profiles have.
    #[serde(
        rename = "totalSampleCount",
        deserialize_with = "de_u64_from_str_or_num"
    )]
    samples: u64,
}

impl TypeInWindow {
    /// What a read of `ProfileItemV3` selects for the types in a window.
    pub const COLUMNS: &'static str =
        "profileType, any(unit) AS unit, sum(sampleCount) AS totalSampleCount";
    /// What follows the conditions of that read: the hundred types with the most samples are told
    /// apart.
    pub const GROUPING: &'static str =
        "GROUP BY profileType ORDER BY totalSampleCount DESC LIMIT 100";

    fn unit(&self) -> Unit {
        if let Some((unit, _)) = known(&self.name) {
            return unit;
        }
        match self.declared_unit.trim().to_ascii_lowercase().as_str() {
            "nanoseconds" | "nanosecond" | "ns" => Unit::Nanoseconds,
            "bytes" | "byte" => Unit::Bytes,
            _ => Unit::Count,
        }
    }
}

/// The types of a window that a share is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OneUnit {
    /// All of the unit that has the most samples.
    pub types: Vec<String>,
    /// Those that have samples in another unit, which cannot be added to them.
    pub left_out: Vec<String>,
}

impl OneUnit {
    /// None of a window without profiles.
    pub fn of(window: &[TypeInWindow]) -> Option<Self> {
        let samples_in = |unit: Unit| {
            let of_unit = window.iter().filter(|one| one.unit() == unit);
            of_unit.fold(0_u64, |sum, one| sum.saturating_add(one.samples))
        };
        let units = window.iter().map(TypeInWindow::unit);
        let read = units.max_by_key(|unit| (samples_in(*unit), Reverse(*unit)))?;
        let (types, others): (Vec<&TypeInWindow>, Vec<&TypeInWindow>) =
            window.iter().partition(|one| one.unit() == read);
        let left_out = others.into_iter().filter(|one| one.samples > 0);
        Some(Self {
            types: names(types.into_iter()),
            left_out: names(left_out),
        })
    }
}

fn names<'a>(types: impl Iterator<Item = &'a TypeInWindow>) -> Vec<String> {
    let mut names: Vec<String> = types.map(|one| one.name.clone()).collect();
    names.sort_unstable();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(types: &[(&str, &str, u64)]) -> Vec<TypeInWindow> {
        let types = types.iter().map(|(name, unit, samples)| TypeInWindow {
            name: (*name).to_string(),
            declared_unit: (*unit).to_string(),
            samples: *samples,
        });
        types.collect()
    }

    #[test]
    fn one_unit_of_a_window_is_read_the_one_with_the_most_samples() {
        for (types, read, left_out) in [
            // Nanoseconds have 150 samples, counts have 80.
            (
                vec![
                    ("cpu", "nanoseconds", 100),
                    ("process_cpu", "nanoseconds", 50),
                    ("samples", "count", 80),
                ],
                vec!["cpu", "process_cpu"],
                vec!["samples"],
            ),
            (
                vec![("cpu", "nanoseconds", 100), ("samples", "count", 500)],
                vec!["samples"],
                vec!["cpu"],
            ),
            // As many of each: time is read first, then memory.
            (
                vec![
                    ("samples", "count", 100),
                    ("inuse_space", "bytes", 100),
                    ("cpu", "nanoseconds", 100),
                ],
                vec!["cpu"],
                vec!["inuse_space", "samples"],
            ),
            (
                vec![("goroutine", "count", 7), ("heap", "bytes", 7)],
                vec!["heap"],
                vec!["goroutine"],
            ),
            // The unit of a known type is its own, whatever its profiles say.
            (
                vec![
                    ("CPU", "count", 3),
                    ("wall", "", 2),
                    ("objects", "bytes", 4),
                ],
                vec!["CPU", "wall"],
                vec!["objects"],
            ),
            // That of another one is what its profiles say, and a count when they say nothing.
            (
                vec![
                    ("gpu", "ns", 5),
                    ("vram", "Bytes", 4),
                    ("unknown", "unknown", 3),
                ],
                vec!["gpu"],
                vec!["unknown", "vram"],
            ),
            // A type without samples is no more left out than read.
            (
                vec![("cpu", "nanoseconds", 9), ("inuse_space", "bytes", 0)],
                vec!["cpu"],
                vec![],
            ),
        ] {
            let one = OneUnit::of(&window(&types));
            let expected = OneUnit {
                types: read.into_iter().map(str::to_string).collect(),
                left_out: left_out.into_iter().map(str::to_string).collect(),
            };
            assert_eq!(one, Some(expected), "{types:?}");
        }
        assert_eq!(OneUnit::of(&[]), None);
    }

    #[test]
    fn a_type_is_called_what_it_measures() {
        for (profile_type, kind) in [
            ("process_cpu", Some("CPU time")),
            ("samples", Some("CPU time")),
            (" Inuse_Space ", Some("memory in use")),
            ("mutex", Some("time waiting on locks")),
            ("alloc_objects", None),
            ("unknown", None),
        ] {
            assert_eq!(kind_of(profile_type), kind, "{profile_type}");
        }
    }
}

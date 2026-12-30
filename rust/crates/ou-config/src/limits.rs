//! Limits that more than one crate holds to, so that each enforces the same
//! value: those an operator sets, read once as the Node release read them
//! (`Server/EnvironmentConfig.ts`, #14400), and one that is fixed.

use crate::{ConfigWarning, EnvSource};

/// The most gzip streams that are read one after another as one, wherever
/// gzip is unpacked: a request, telemetry, a file Data Security reads.
pub const MAX_GZIP_STREAMS: usize = 50_000;

/// The most files that one form may hold (Node's `MAX_MULTIPART_FILES`), and
/// what `SOURCE_MAP_MAX_FILES_PER_REQUEST` is narrowed to.
pub const MAX_FORM_FILES: usize = 50;

/// The largest one source map may be, and what
/// `SOURCE_MAP_MAX_FILE_SIZE_BYTES` is narrowed to: the shared multipart
/// ceiling (`MAX_MULTIPART_FILE_BYTES`, 50 MiB).
pub const SOURCE_MAP_FILE_SIZE_CEILING: usize = 50 * 1024 * 1024;

/// The most source maps one release may hold, and what
/// `SOURCE_MAP_MAX_MAPS_PER_RELEASE` is narrowed to (`LIMIT_MAX`).
pub const SOURCE_MAP_MAPS_PER_RELEASE_CEILING: usize = 10_000;

/// What the source map and dSYM uploads accept (`SOURCE_MAP_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceMapLimits {
    /// `SOURCE_MAP_MAX_FILES_PER_REQUEST`: files in one upload, of source
    /// maps and of dSYMs (default and most 50).
    pub max_files_per_request: usize,
    /// `SOURCE_MAP_MAX_FILE_SIZE_BYTES`: the size of one map, as uploaded and
    /// as decoded (default and most 50 MiB).
    pub max_file_size_bytes: usize,
    /// `SOURCE_MAP_MAX_MAPS_PER_RELEASE`: the distinct maps one release of a
    /// service may hold (default 1000, at most 10000).
    pub max_maps_per_release: usize,
}

impl Default for SourceMapLimits {
    /// Node's defaults, which `config.example.env` and the chart ship.
    fn default() -> Self {
        Self {
            max_files_per_request: MAX_FORM_FILES,
            max_file_size_bytes: SOURCE_MAP_FILE_SIZE_CEILING,
            max_maps_per_release: 1000,
        }
    }
}

impl SourceMapLimits {
    /// The limits `env` sets. Each is a whole number of 1 or more, else its
    /// default with a warning; one above its ceiling is narrowed to it, as
    /// Node's `parseClampedIntegerFromEnv` narrows it.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let defaults = Self::default();
        Self {
            max_files_per_request: narrowed(
                env,
                "SOURCE_MAP_MAX_FILES_PER_REQUEST",
                (defaults.max_files_per_request, MAX_FORM_FILES),
                warnings,
            ),
            max_file_size_bytes: narrowed(
                env,
                "SOURCE_MAP_MAX_FILE_SIZE_BYTES",
                (defaults.max_file_size_bytes, SOURCE_MAP_FILE_SIZE_CEILING),
                warnings,
            ),
            max_maps_per_release: narrowed(
                env,
                "SOURCE_MAP_MAX_MAPS_PER_RELEASE",
                (
                    defaults.max_maps_per_release,
                    SOURCE_MAP_MAPS_PER_RELEASE_CEILING,
                ),
                warnings,
            ),
        }
    }
}

/// `key` as a whole number of 1 or more, narrowed to `ceiling`; `default`
/// when it is unset, empty or not such a number.
fn narrowed(
    env: &EnvSource,
    key: &str,
    (default, ceiling): (usize, usize),
    warnings: &mut Vec<ConfigWarning>,
) -> usize {
    let fallback = i64::try_from(default).unwrap_or(i64::MAX);
    let value = env.parse_int(key, fallback, Some(1), None, warnings);
    usize::try_from(value).unwrap_or(default).min(ceiling)
}

/// What a project on the Free plan may have, where the server bills its
/// projects (`ALLOWED_*_IN_FREE_PLAN`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreePlanLimits {
    /// `ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`: active monitors (default 10).
    pub active_monitors: u64,
    /// `ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN`: status pages (default 1).
    pub status_pages: u64,
    /// `ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN`: subscribers of its status
    /// pages together (default 100).
    pub subscribers: u64,
}

impl Default for FreePlanLimits {
    /// Node's defaults.
    fn default() -> Self {
        Self {
            active_monitors: 10,
            status_pages: 1,
            subscribers: 100,
        }
    }
}

impl FreePlanLimits {
    /// The limits `env` sets: each a whole number of 0 or more (0 allows
    /// none), else its default with a warning, as Node's `parseIntEnvVar`
    /// reads them.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let defaults = Self::default();
        let read = |key: &str, default: u64, warnings: &mut Vec<ConfigWarning>| {
            let fallback = i64::try_from(default).unwrap_or(i64::MAX);
            u64::try_from(env.parse_int(key, fallback, Some(0), None, warnings)).unwrap_or(default)
        };
        Self {
            active_monitors: crate::free_plan_active_monitor_limit(env, warnings),
            status_pages: read(
                "ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN",
                defaults.status_pages,
                warnings,
            ),
            subscribers: read(
                "ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN",
                defaults.subscribers,
                warnings,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    fn source_maps(pairs: &[(&str, &str)]) -> (SourceMapLimits, Vec<String>) {
        let mut warnings = Vec::new();
        let limits = SourceMapLimits::from_env(&env(pairs), &mut warnings);
        (limits, warnings.into_iter().map(|w| w.key).collect())
    }

    #[test]
    fn source_map_limits_default_to_what_config_example_env_ships() {
        let (limits, warned) = source_maps(&[]);
        assert_eq!(
            limits,
            SourceMapLimits {
                max_files_per_request: 50,
                max_file_size_bytes: 52_428_800,
                max_maps_per_release: 1000,
            }
        );
        assert!(warned.is_empty());
        assert_eq!(SourceMapLimits::default(), limits);
    }

    #[test]
    fn source_map_limits_are_read_and_narrowed_to_their_ceilings() {
        let (lowered, _) = source_maps(&[
            ("SOURCE_MAP_MAX_FILES_PER_REQUEST", "10"),
            ("SOURCE_MAP_MAX_FILE_SIZE_BYTES", "1048576"),
            ("SOURCE_MAP_MAX_MAPS_PER_RELEASE", "5000"),
        ]);
        assert_eq!(lowered.max_files_per_request, 10);
        assert_eq!(lowered.max_file_size_bytes, 1_048_576);
        assert_eq!(lowered.max_maps_per_release, 5000);
        // Above a ceiling: narrowed to it, without a warning.
        let (raised, warned) = source_maps(&[
            ("SOURCE_MAP_MAX_FILES_PER_REQUEST", "500"),
            ("SOURCE_MAP_MAX_FILE_SIZE_BYTES", "999999999"),
            ("SOURCE_MAP_MAX_MAPS_PER_RELEASE", "20000"),
        ]);
        assert_eq!(raised.max_files_per_request, 50);
        assert_eq!(raised.max_file_size_bytes, 50 * 1024 * 1024);
        assert_eq!(raised.max_maps_per_release, 10_000);
        assert!(warned.is_empty());
    }

    #[test]
    fn a_source_map_limit_that_is_no_whole_number_above_0_warns_and_keeps_its_default() {
        let (limits, warned) = source_maps(&[
            ("SOURCE_MAP_MAX_FILES_PER_REQUEST", "0"),
            ("SOURCE_MAP_MAX_FILE_SIZE_BYTES", "-1"),
            ("SOURCE_MAP_MAX_MAPS_PER_RELEASE", "lots"),
        ]);
        assert_eq!(limits, SourceMapLimits::default());
        assert_eq!(
            warned,
            [
                "SOURCE_MAP_MAX_FILES_PER_REQUEST",
                "SOURCE_MAP_MAX_FILE_SIZE_BYTES",
                "SOURCE_MAP_MAX_MAPS_PER_RELEASE"
            ]
        );
    }

    #[test]
    fn free_plan_limits_are_read_from_0() {
        let read = |pairs: &[(&str, &str)]| {
            let mut warnings = Vec::new();
            let limits = FreePlanLimits::from_env(&env(pairs), &mut warnings);
            (limits, warnings.len())
        };
        assert_eq!(read(&[]), (FreePlanLimits::default(), 0));
        assert_eq!(
            FreePlanLimits::default(),
            FreePlanLimits {
                active_monitors: 10,
                status_pages: 1,
                subscribers: 100
            }
        );
        assert_eq!(
            read(&[
                ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "25"),
                ("ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN", "3"),
                ("ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN", "0"),
            ]),
            (
                FreePlanLimits {
                    active_monitors: 25,
                    status_pages: 3,
                    subscribers: 0
                },
                0
            )
        );
        assert_eq!(
            read(&[
                ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "ten"),
                ("ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN", "-1"),
                ("ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN", "many"),
            ]),
            (FreePlanLimits::default(), 3)
        );
    }
}

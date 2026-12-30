//! The Sensitive data rules, over a pull request's files (Node's
//! `ProductionReview/SensitiveData/SensitiveDataRules.ts` at `9d77202ce4e`).
//!
//! Each file a pull request adds or changes is read by the rules that are for it:
//!
//! - infrastructure code ([`super::infrastructure_rules`]), wherever it is - in a test, a fixture
//!   or generated code too: what a module's test opens to the world, the module does;
//! - migrations and models ([`super::migration_rules`]), and code that writes to telemetry
//!   ([`super::telemetry_write_rules`]), only outside tests, fixtures and generated code;
//! - nothing of a dependency's copy (vendor/, node_modules/).
//!
//! What they find is ordered - what can fail the check first, then the most severe, then as the
//! files list them - and held to `SENSITIVE_DATA_LIMITS`: a few points a file, a few in all.
//! Pure: the files and the project's own data types are all it reads.

use ou_ai::production_review::diff::CODE_FILE_EXTENSIONS;
use ou_ai::production_review::sensitive_report::SENSITIVE_DATA_LIMITS;
use ou_database_agent::js::js_trim;

use super::candidate::{compare_candidates, SensitiveDataCandidate};
use super::infrastructure_rules::find_infrastructure_leaks;
use super::migration_rules::{find_sensitive_columns, ColumnsInput, PASSWORD_HASHING_MARKERS};
use super::names::{ProjectDataTypeHints, SensitiveNameMatcher};
use super::patch::{
    extension_of, is_generated_path, is_test_path, is_vendored_path, read_patch_lines, PatchLine,
    PatchLineKind,
};
use super::telemetry_write_rules::{find_telemetry_writes, TelemetryWritesInput};

/// A file of a pull request, as its host lists it (`SensitiveDataFileInput`).
#[derive(Debug, Clone, Copy)]
pub struct SensitiveDataFileInput<'a> {
    pub filename: &'a str,
    pub status: &'a str,
    pub patch: Option<&'a str>,
}

/// What the rules found (`SensitiveDataRulesResult`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SensitiveDataRulesResult {
    /// The candidates kept, in order.
    pub candidates: Vec<SensitiveDataCandidate>,
    /// What the rules found past the limits.
    pub more_count: usize,
}

/// `hashesPasswords`: whether any added line of the change hashes passwords.
fn hashes_passwords(files: &[(String, Vec<PatchLine>)]) -> bool {
    files.iter().any(|(_, lines)| {
        lines.iter().any(|line| {
            if line.kind != PatchLineKind::Added {
                return false;
            }
            let lower = line.text.to_lowercase();
            PASSWORD_HASHING_MARKERS
                .iter()
                .any(|marker| lower.contains(marker))
        })
    })
}

/// `SensitiveDataRules.find`.
pub fn find_sensitive_data(
    files: &[SensitiveDataFileInput<'_>],
    project_types: &[ProjectDataTypeHints],
) -> SensitiveDataRulesResult {
    let matcher = SensitiveNameMatcher::new(project_types);
    let mut read: Vec<(String, Vec<PatchLine>)> = Vec::new();
    for file in files {
        let path = js_trim(file.filename);
        let Some(patch) = file.patch.filter(|patch| !patch.is_empty()) else {
            continue;
        };
        if path.is_empty() || file.status == "removed" || is_vendored_path(path) {
            continue;
        }
        read.push((path.to_string(), read_patch_lines(Some(patch))));
    }
    let is_hashing_passwords = hashes_passwords(&read);
    let mut found: Vec<SensitiveDataCandidate> = Vec::new();
    let mut more_count = 0;
    for (path, lines) in &read {
        let mut file_candidates = find_infrastructure_leaks(path, lines);
        let is_read_for_code = !is_test_path(path) && !is_generated_path(path, lines);
        if is_read_for_code {
            file_candidates.extend(find_sensitive_columns(ColumnsInput {
                path,
                lines,
                matcher: &matcher,
                hashes_passwords: is_hashing_passwords,
            }));
            if CODE_FILE_EXTENSIONS.contains(&extension_of(path).as_str()) {
                file_candidates.extend(find_telemetry_writes(TelemetryWritesInput {
                    path,
                    lines,
                    matcher: &matcher,
                }));
            }
        }
        // One point a line: a column a migration's SQL and its ORM both name.
        file_candidates.sort_by(compare_candidates);
        let mut seen: Vec<String> = Vec::new();
        let mut kept: Vec<SensitiveDataCandidate> = Vec::new();
        for candidate in file_candidates {
            let key = format!(
                "{}\u{0}{}",
                candidate.line,
                candidate.subject.to_lowercase()
            );
            if !seen.contains(&key) {
                seen.push(key);
                kept.push(candidate);
            }
        }
        more_count += kept
            .len()
            .saturating_sub(SENSITIVE_DATA_LIMITS.max_points_per_file);
        kept.truncate(SENSITIVE_DATA_LIMITS.max_points_per_file);
        found.extend(kept);
    }
    found.sort_by(compare_candidates);
    more_count += found.len().saturating_sub(SENSITIVE_DATA_LIMITS.max_points);
    found.truncate(SENSITIVE_DATA_LIMITS.max_points);
    SensitiveDataRulesResult {
        candidates: found,
        more_count,
    }
}

#[cfg(test)]
mod tests;

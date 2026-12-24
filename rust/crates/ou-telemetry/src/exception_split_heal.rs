//! An exception a failed lookup split, merged back into the one it was split from (#11027):
//! Node's `TelemetryExceptionSplitHeal`, and the pieces of `ExceptionUtil` that tell such a
//! duplicate apart as an occurrence does (`GROUP_FINGERPRINT_LOOKUP_SQL`,
//! `knownGroupsOfLookupRows`, `splitByFailedLookupOf`).
//!
//! Until #11027, when ingest could not read which of an occurrence's fingerprints an exception
//! exists under, it filed the occurrence under the one grouping v1 gives it. For an exception
//! made since grouping v2 - under v2, v3, v4 or a keyed fingerprint - no exception exists under
//! v1, so the upsert made one: a duplicate, first seen then, and New Exception fired again for
//! an old error. And as every occurrence tries v1 first, every later one found the duplicate.
//!
//! Such a duplicate is told apart by when it was made: an exception under an occurrence's v1
//! fingerprint made after an exception under a fingerprint the same occurrence tries later.
//! Since grouping v2 nothing but that failure makes an exception under v1, and every exception
//! made under v1 before grouping v2 is older than any made since.
//!
//! It is merged into the one it was split from ([`crate::exception_merge::merge_exceptions`]),
//! as OneUptime: the older one survives, its first seen as it was, and takes in the duplicate's
//! count and seen times; Unmerge undoes it, as any merge. Nothing fires. Merged into another one
//! since, the one it was split from stands for that one. A person's call stands: a duplicate a
//! person merged elsewhere, or took out of a merge, is left as it is.

use crate::exception_merge::{merge_exceptions, ExceptionMergeOutcome, MergeActor};
use crate::exception_store::GROUP_FINGERPRINT_LOOKUP_SQL;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::collections::HashMap;

/// What is known of a fingerprint an occurrence may belong to (Node's `KnownGroup`): whether
/// an exception exists under it, where its exception moved when the row only keeps a former
/// fingerprint (#10619), when the exception was made, and what it is merged into.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownGroup {
    /// An exception exists under it.
    pub exists: bool,
    /// The fingerprint of the exception the row keeps it for, when it only keeps a former one.
    pub moved_to: Option<String>,
    /// When the exception was made, in milliseconds: the moved one's, for a former fingerprint.
    pub created_at_ms: Option<i64>,
    /// The exception it is merged into, by id.
    pub merged_into: Option<String>,
}

/// One row of [`GROUP_FINGERPRINT_LOOKUP_SQL`] (Node's `GroupLookupRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupLookupRow {
    /// The fingerprint the row is under.
    pub fingerprint: String,
    /// Where its exception moved, for a row that only keeps a former fingerprint.
    pub moved_to: Option<String>,
    /// When the exception was made.
    pub created_at: Option<DateTime<Utc>>,
    /// What the row is merged into.
    pub merged_into: Option<String>,
}

/// What the lookup's rows say of each fingerprint they name, by fingerprint (Node's
/// `knownGroupsOfLookupRows`). A fingerprint no row names is not in the map.
pub fn known_groups_of_lookup_rows(rows: &[GroupLookupRow]) -> HashMap<String, KnownGroup> {
    let mut existing = HashMap::with_capacity(rows.len());
    for row in rows {
        existing.insert(
            row.fingerprint.clone(),
            KnownGroup {
                exists: true,
                moved_to: row.moved_to.clone().filter(|moved| !moved.is_empty()),
                created_at_ms: row.created_at.map(|at| at.timestamp_millis()),
                merged_into: row.merged_into.clone().filter(|id| !id.is_empty()),
            },
        );
    }
    existing
}

/// A row of [`GROUP_FINGERPRINT_LOOKUP_SQL`], column by column.
type LookupRowColumns = (
    String,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
);

/// Which of `fingerprints` an exception of the project exists under, read as ingest reads it
/// (Node's `readKnownGroups`, without its retries: a caller that fails stops where it is).
pub async fn read_known_groups(
    pool: &PgPool,
    project_id: &str,
    fingerprints: &[String],
) -> Result<HashMap<String, KnownGroup>, sqlx::Error> {
    if fingerprints.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<LookupRowColumns> = sqlx::query_as(GROUP_FINGERPRINT_LOOKUP_SQL)
        .bind(project_id)
        .bind(fingerprints)
        .fetch_all(pool)
        .await?;
    let rows: Vec<GroupLookupRow> = rows
        .into_iter()
        .map(
            |(fingerprint, moved_to, created_at, merged_into)| GroupLookupRow {
                fingerprint,
                moved_to,
                created_at,
                merged_into,
            },
        )
        .collect();
    Ok(known_groups_of_lookup_rows(&rows))
}

/// The key the duplicate test knows a fingerprint by: its project's and its own.
pub fn known_key(project_id: &str, fingerprint: &str) -> String {
    format!("{project_id}|{fingerprint}")
}

/// One occurrence's fingerprints, as the duplicate test reads them (Node's
/// `GroupFingerprintCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintCandidate {
    /// Its project.
    pub project_id: String,
    /// The resource it was reported by: an exception is one of its resource's.
    pub primary_entity_id: Option<String>,
    /// Grouping v1's fingerprint (its `fingerprint`).
    pub v1: String,
    /// The one a new exception is made under (its `fingerprintV2`).
    pub v2: String,
    /// The exceptions it may already belong to, tried in order (its `fingerprintCandidates`).
    pub candidates: Option<Vec<String>>,
}

impl FingerprintCandidate {
    /// The fingerprints tried for it, in order (Node's `fingerprintsToTry`): its candidates, or
    /// its v1 alone when it names none.
    pub fn fingerprints_to_try(&self) -> Vec<&str> {
        match &self.candidates {
            Some(candidates) => candidates.iter().map(String::as_str).collect(),
            None if self.v2 == self.v1 => Vec::new(),
            None => vec![self.v1.as_str()],
        }
    }
}

/// A duplicate a failed lookup made (Node's `ExceptionSplitByFailedLookup`): the fingerprint it
/// was made under, the occurrence's v1, and the one the exception it was split from is found
/// under, in its project and resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionSplitByFailedLookup {
    /// The project.
    pub project_id: String,
    /// The resource.
    pub primary_entity_id: String,
    /// The fingerprint the duplicate was made under.
    pub duplicate: String,
    /// The fingerprint the exception it was split from is found under.
    pub original: String,
}

/// Whether the exception an occurrence finds (`found`) is a duplicate a failed lookup made
/// (Node's `ExceptionUtil.splitByFailedLookupOf`): it is under the occurrence's v1, and an
/// exception under a fingerprint the occurrence tries later was made before it. `None` when it
/// is not, when the read does not say when either was made, and for one merged already or that
/// only keeps a former fingerprint.
pub fn split_by_failed_lookup_of(
    candidate: &FingerprintCandidate,
    found: &str,
    known: &HashMap<String, KnownGroup>,
) -> Option<ExceptionSplitByFailedLookup> {
    let primary_entity_id = candidate
        .primary_entity_id
        .as_deref()
        .filter(|id| !id.is_empty())?;
    if found != candidate.v1 || candidate.v1 == candidate.v2 {
        return None;
    }
    let duplicate = known.get(&known_key(&candidate.project_id, found))?;
    if !duplicate.exists || duplicate.moved_to.is_some() || duplicate.merged_into.is_some() {
        return None;
    }
    let duplicate_made_at = duplicate.created_at_ms?;

    let tried = candidate.fingerprints_to_try();
    // Node's `tried.indexOf(found) + 1`: from the start when it is not among them.
    let after = tried
        .iter()
        .position(|fingerprint| *fingerprint == found)
        .map_or(0, |index| index + 1);
    for fingerprint in tried.iter().skip(after) {
        let Some(group) = known.get(&known_key(&candidate.project_id, fingerprint)) else {
            continue;
        };
        if !group.exists {
            continue;
        }
        // The first one tried after it is the one it was split from, if any.
        return match group.created_at_ms {
            Some(original_made_at) if duplicate_made_at > original_made_at => {
                Some(ExceptionSplitByFailedLookup {
                    project_id: candidate.project_id.clone(),
                    primary_entity_id: primary_entity_id.to_string(),
                    duplicate: found.to_string(),
                    original: (*fingerprint).to_string(),
                })
            }
            _ => None,
        };
    }
    None
}

/// What a heal did (Node's `ExceptionSplitHealOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionSplitHealOutcome {
    /// Merged now, into the one it was split from (or that one's survivor).
    Merged,
    /// Merged into it already: by an earlier occurrence, or by a person.
    AlreadyMerged,
    /// Not a duplicate a failed lookup made: made before the other, or a row that only keeps a
    /// former fingerprint.
    NotADuplicate,
    /// A person merged it into another one, or took it out of a merge.
    LeftToAPerson,
    /// One of the two no longer exists.
    NotFound,
    /// The merge failed; the next try tries again.
    Failed,
}

/// The two exceptions of one project and resource under each of the fingerprints named,
/// deleted ones left out (Node's `SPLIT_HEAL_ROWS_SQL`).
pub const SPLIT_HEAL_ROWS_SQL: &str = r#"SELECT "_id"::text AS "id", "fingerprint", "createdAt", "mergedIntoTelemetryExceptionId"::text AS "mergedIntoId", "formerFingerprintOfTelemetryExceptionId"::text AS "formerFingerprintOfId" FROM "TelemetryException" WHERE "projectId" = $1::uuid AND "primaryEntityId" = $2::uuid AND "fingerprint" = ANY($3::text[]) AND "deletedAt" IS NULL"#;

/// One exception by its id: the one a row that only keeps a former fingerprint is kept for, or
/// the one an exception was merged into (Node's `SPLIT_HEAL_ROW_BY_ID_SQL`).
pub const SPLIT_HEAL_ROW_BY_ID_SQL: &str = r#"SELECT "_id"::text AS "id", "fingerprint", "createdAt", "mergedIntoTelemetryExceptionId"::text AS "mergedIntoId", "formerFingerprintOfTelemetryExceptionId"::text AS "formerFingerprintOfId" FROM "TelemetryException" WHERE "_id" = $1::uuid AND "projectId" = $2::uuid AND "deletedAt" IS NULL"#;

/// Whether a person ever took the exception out of a merge: Node's `UnmergedFrom` entry on its
/// timeline. Before this release the unmerge here wrote `Unmerged` on the exception it took out
/// as well as on the one it was merged into, so either counts: a pair it cannot tell apart is
/// left as two, which is what it is.
const WAS_UNMERGED_SQL: &str = r#"SELECT COUNT(*) FROM "TelemetryExceptionActivity" WHERE "projectId" = $1::uuid AND "telemetryExceptionId" = $2::uuid AND "activityType" IN ('UnmergedFrom', 'Unmerged') AND "deletedAt" IS NULL"#;

/// One exception as the heal reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HealRow {
    id: String,
    fingerprint: String,
    created_at: Option<DateTime<Utc>>,
    merged_into_id: Option<String>,
    former_fingerprint_of_id: Option<String>,
}

/// A row of [`SPLIT_HEAL_ROWS_SQL`] or [`SPLIT_HEAL_ROW_BY_ID_SQL`], column by column. One read by
/// its id may have no fingerprint: the API makes an exception without.
type HealRowColumns = (
    String,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<String>,
);

impl From<HealRowColumns> for HealRow {
    fn from(
        (id, fingerprint, created_at, merged_into_id, former_fingerprint_of_id): HealRowColumns,
    ) -> Self {
        Self {
            id,
            fingerprint: fingerprint.unwrap_or_default(),
            created_at,
            merged_into_id,
            former_fingerprint_of_id,
        }
    }
}

fn same_id(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) if !x.is_empty() && !y.is_empty() => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

/// Merges the duplicate a failed lookup made back into the exception it was split from (Node's
/// `TelemetryExceptionSplitHeal.heal`), reading both rows again and holding to its own rules:
/// the duplicate made after the other, and no person merged it elsewhere or took it out of a
/// merge. Never fails: what went wrong is [`ExceptionSplitHealOutcome::Failed`], logged.
pub async fn heal(pool: &PgPool, pair: &ExceptionSplitByFailedLookup) -> ExceptionSplitHealOutcome {
    if pair.project_id.is_empty()
        || pair.primary_entity_id.is_empty()
        || pair.duplicate.is_empty()
        || pair.original.is_empty()
        || pair.duplicate == pair.original
    {
        return ExceptionSplitHealOutcome::NotFound;
    }
    match heal_or_fail(pool, pair).await {
        Ok(outcome) => outcome,
        Err(err) => {
            tracing::warn!(
                "Could not merge exception {} of project {}, which a failed lookup split from exception {}, back into it; the next try goes on: {err}",
                pair.duplicate,
                pair.project_id,
                pair.original
            );
            ExceptionSplitHealOutcome::Failed
        }
    }
}

async fn heal_or_fail(
    pool: &PgPool,
    pair: &ExceptionSplitByFailedLookup,
) -> Result<ExceptionSplitHealOutcome, Box<dyn std::error::Error + Send + Sync>> {
    let fingerprints = vec![pair.duplicate.clone(), pair.original.clone()];
    let rows: Vec<HealRow> = sqlx::query_as::<_, HealRowColumns>(SPLIT_HEAL_ROWS_SQL)
        .bind(&pair.project_id)
        .bind(&pair.primary_entity_id)
        .bind(&fingerprints)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(HealRow::from)
        .collect();

    let duplicate = rows.iter().find(|row| row.fingerprint == pair.duplicate);
    let original = rows.iter().find(|row| row.fingerprint == pair.original);
    let (Some(duplicate), Some(original)) = (duplicate, original) else {
        return Ok(ExceptionSplitHealOutcome::NotFound);
    };

    // A row that only keeps a former fingerprint is no duplicate (#10619).
    if duplicate.former_fingerprint_of_id.is_some() {
        return Ok(ExceptionSplitHealOutcome::NotADuplicate);
    }

    // The one it was split from was moved to a private fingerprint since: that one.
    let original = match &original.former_fingerprint_of_id {
        Some(moved_to) => match read_by_id(pool, &pair.project_id, moved_to).await? {
            Some(row) => row,
            None => return Ok(ExceptionSplitHealOutcome::NotFound),
        },
        None => original.clone(),
    };

    // Made before the other, or when either was made is not known: not one.
    match (duplicate.created_at, original.created_at) {
        (Some(duplicate_made_at), Some(original_made_at))
            if duplicate_made_at.timestamp_millis() > original_made_at.timestamp_millis() => {}
        _ => return Ok(ExceptionSplitHealOutcome::NotADuplicate),
    }

    // Merged into another one since: that one stands for it.
    let survivor = match &original.merged_into_id {
        Some(merged_into) => match read_by_id(pool, &pair.project_id, merged_into).await? {
            Some(row) => row,
            None => return Ok(ExceptionSplitHealOutcome::NotFound),
        },
        None => original,
    };

    // Already one exception, whichever way they were merged.
    if same_id(duplicate.merged_into_id.as_deref(), Some(&survivor.id))
        || same_id(Some(&survivor.id), Some(&duplicate.id))
    {
        return Ok(ExceptionSplitHealOutcome::AlreadyMerged);
    }

    // Merged into another one by a person: their call stands.
    if duplicate.merged_into_id.is_some() {
        return Ok(ExceptionSplitHealOutcome::LeftToAPerson);
    }

    // Taken out of a merge by a person: their call stands.
    let unmerged: i64 = sqlx::query_scalar(WAS_UNMERGED_SQL)
        .bind(&pair.project_id)
        .bind(&duplicate.id)
        .fetch_one(pool)
        .await?;
    if unmerged > 0 {
        return Ok(ExceptionSplitHealOutcome::LeftToAPerson);
    }

    let result = merge_exceptions(
        pool,
        &survivor.id,
        std::slice::from_ref(&duplicate.id),
        MergeActor::oneuptime(),
    )
    .await?;

    let outcome = result
        .merged
        .iter()
        .find(|entry| same_id(Some(&entry.telemetry_exception_id), Some(&duplicate.id)))
        .map(|entry| entry.outcome);
    if outcome == Some(ExceptionMergeOutcome::Merged) {
        tracing::info!(
            "Merged exception {} of project {}, which a failed lookup split from exception {}, back into it.",
            duplicate.id,
            pair.project_id,
            survivor.id
        );
        return Ok(ExceptionSplitHealOutcome::Merged);
    }
    Ok(ExceptionSplitHealOutcome::AlreadyMerged)
}

async fn read_by_id(
    pool: &PgPool,
    project_id: &str,
    id: &str,
) -> Result<Option<HealRow>, sqlx::Error> {
    Ok(
        sqlx::query_as::<_, HealRowColumns>(SPLIT_HEAL_ROW_BY_ID_SQL)
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?
            .map(HealRow::from),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(candidates: &[&str]) -> FingerprintCandidate {
        FingerprintCandidate {
            project_id: "p".to_string(),
            primary_entity_id: Some("s".to_string()),
            v1: "v1".to_string(),
            v2: "v4".to_string(),
            candidates: Some(candidates.iter().map(|c| (*c).to_string()).collect()),
        }
    }

    fn group(created_at_ms: Option<i64>) -> KnownGroup {
        KnownGroup {
            exists: true,
            created_at_ms,
            ..KnownGroup::default()
        }
    }

    fn known(entries: &[(&str, KnownGroup)]) -> HashMap<String, KnownGroup> {
        entries
            .iter()
            .map(|(fingerprint, group)| (known_key("p", fingerprint), group.clone()))
            .collect()
    }

    #[test]
    fn a_v1_exception_made_after_the_first_one_tried_after_it_is_a_duplicate() {
        let known = known(&[
            ("v1", group(Some(2_000))),
            ("kv1", KnownGroup::default()),
            ("v2", group(Some(1_000))),
            ("v4", group(Some(500))),
        ]);
        assert_eq!(
            split_by_failed_lookup_of(&candidate(&["v1", "kv1", "v2", "v4"]), "v1", &known),
            Some(ExceptionSplitByFailedLookup {
                project_id: "p".to_string(),
                primary_entity_id: "s".to_string(),
                duplicate: "v1".to_string(),
                original: "v2".to_string(),
            })
        );
    }

    #[test]
    fn made_before_or_at_the_same_moment_is_never_one() {
        for made_at in [500, 1_000] {
            let known = known(&[("v1", group(Some(made_at))), ("v2", group(Some(1_000)))]);
            assert_eq!(
                split_by_failed_lookup_of(&candidate(&["v1", "v2"]), "v1", &known),
                None
            );
        }
    }

    #[test]
    fn nothing_is_assumed_where_the_read_does_not_say_when_one_was_made() {
        let known_a = known(&[("v1", group(None)), ("v2", group(Some(1_000)))]);
        let known_b = known(&[("v1", group(Some(2_000))), ("v2", group(None))]);
        for known in [known_a, known_b] {
            assert_eq!(
                split_by_failed_lookup_of(&candidate(&["v1", "v2"]), "v1", &known),
                None
            );
        }
    }

    #[test]
    fn a_merged_or_moved_row_a_found_fingerprint_other_than_v1_or_no_resource_is_not_one() {
        let merged = KnownGroup {
            merged_into: Some("x".to_string()),
            ..group(Some(2_000))
        };
        let moved = KnownGroup {
            moved_to: Some("kv1".to_string()),
            ..group(Some(2_000))
        };
        for duplicate in [merged, moved] {
            let known = known(&[("v1", duplicate), ("v2", group(Some(1_000)))]);
            assert_eq!(
                split_by_failed_lookup_of(&candidate(&["v1", "v2"]), "v1", &known),
                None
            );
        }
        let known = known(&[("v1", group(Some(2_000))), ("v2", group(Some(1_000)))]);
        assert_eq!(
            split_by_failed_lookup_of(&candidate(&["v1", "v2"]), "v2", &known),
            None
        );
        let mut no_resource = candidate(&["v1", "v2"]);
        no_resource.primary_entity_id = None;
        assert_eq!(split_by_failed_lookup_of(&no_resource, "v1", &known), None);
        let mut same = candidate(&["v1", "v2"]);
        same.v2 = "v1".to_string();
        assert_eq!(split_by_failed_lookup_of(&same, "v1", &known), None);
    }

    #[test]
    fn with_no_exception_under_a_later_fingerprint_its_error_is_its_own() {
        let known = known(&[("v1", group(Some(2_000))), ("v2", KnownGroup::default())]);
        assert_eq!(
            split_by_failed_lookup_of(&candidate(&["v1", "v2", "v4"]), "v1", &known),
            None
        );
    }

    #[test]
    fn the_lookup_rows_read_as_ingest_reads_them() {
        let at = DateTime::from_timestamp_millis(1_700_000_000_123);
        let groups = known_groups_of_lookup_rows(&[
            GroupLookupRow {
                fingerprint: "a".to_string(),
                moved_to: Some(String::new()),
                created_at: at,
                merged_into: Some(String::new()),
            },
            GroupLookupRow {
                fingerprint: "b".to_string(),
                moved_to: Some("c".to_string()),
                created_at: None,
                merged_into: Some("m".to_string()),
            },
        ]);
        assert_eq!(
            groups.get("a"),
            Some(&KnownGroup {
                exists: true,
                moved_to: None,
                created_at_ms: Some(1_700_000_000_123),
                merged_into: None,
            })
        );
        assert_eq!(
            groups.get("b"),
            Some(&KnownGroup {
                exists: true,
                moved_to: Some("c".to_string()),
                created_at_ms: None,
                merged_into: Some("m".to_string()),
            })
        );
        assert!(!groups.contains_key("c"));
    }

    #[test]
    fn a_candidate_naming_none_tries_its_v1_alone() {
        let mut bare = candidate(&[]);
        bare.candidates = None;
        assert_eq!(bare.fingerprints_to_try(), vec!["v1"]);
        bare.v2 = "v1".to_string();
        assert!(bare.fingerprints_to_try().is_empty());
    }
}

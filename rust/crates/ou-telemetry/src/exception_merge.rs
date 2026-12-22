//! Merging exceptions that are the same bug (Node's `TelemetryExceptionMerge.merge`): the part
//! a person's merge (`POST /telemetry-exception/merge/{id}`) and OneUptime's own merge of a
//! duplicate a failed lookup made ([`crate::exception_split_heal`]) share, once the caller may
//! edit every exception it names.
//!
//! Merging one exception into another, the survivor:
//! - the survivor's count, first and last seen and releases take in the merged one's, and
//!   from then on ingest counts every new occurrence of the merged fingerprint on both;
//! - the merged exception leaves the lists and counts, and keeps its own count and state, so
//!   unmerging gives it back as it would have been;
//! - the exceptions merged into the merged one move to the survivor, counts and all: nothing
//!   is ever merged into a merged exception;
//! - each timeline says so (`Merged` on the survivor, `MergedInto` on each exception that
//!   moved), credited to whoever asked: a person, or OneUptime.
//!
//! Only exceptions of one service merge. Merging again what is merged into the survivor
//! already changes nothing.

use chrono::{DateTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use uuid::Uuid;

/// The columns a merge, an unmerge and a heal read of the rows they lock.
pub const LOCKED_ROW_SELECT: &str = r#"
SELECT "_id"::text AS "id",
       "projectId"::text AS "projectId",
       "primaryEntityId"::text AS "primaryEntityId",
       "fingerprint",
       "mergedIntoTelemetryExceptionId"::text AS "mergedIntoId",
       "formerFingerprintOfTelemetryExceptionId"::text AS "formerFingerprintOfId",
       COALESCE("occuranceCount", 0)::int AS "occuranceCount",
       "firstSeenAt",
       "lastSeenAt",
       "firstSeenInRelease",
       "lastSeenInRelease",
       COALESCE("unhandled", false) AS "unhandled"
FROM "TelemetryException"
"#;

/// Who a merge is credited to on the exceptions' timelines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeActor<'a> {
    /// The person who asked, when a person did and is known.
    pub user_id: Option<&'a str>,
    /// What the entries' `createdByActorType` says: `User` for a request, `System` for
    /// OneUptime.
    pub actor_type: &'static str,
}

impl<'a> MergeActor<'a> {
    /// A request's: the person who made it, if known.
    pub fn person(user_id: Option<&'a str>) -> Self {
        Self {
            user_id,
            actor_type: "User",
        }
    }

    /// OneUptime's own, as when it merges back a duplicate: no person asked, and none is named.
    pub fn oneuptime() -> Self {
        Self {
            user_id: None,
            actor_type: "System",
        }
    }

    /// The person, when the id is one.
    fn valid_user(&self) -> Option<&'a str> {
        self.user_id.filter(|user| Uuid::parse_str(user).is_ok())
    }
}

/// One exception as a merge, an unmerge or a heal locks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedExceptionRow {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project_id: String,
    /// The service (or other resource) it is of.
    pub primary_entity_id: String,
    /// The exception it is merged into, if it is.
    pub merged_into_id: Option<String>,
    /// The exception whose former fingerprint the row only keeps, if it does (#10619).
    pub former_fingerprint_of_id: Option<String>,
    /// Its count.
    pub occurance_count: i32,
    /// When it was first seen.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// When it was last seen.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// The release it was first seen in.
    pub first_seen_in_release: Option<String>,
    /// The release it was last seen in.
    pub last_seen_in_release: Option<String>,
    /// Whether one of its occurrences was unhandled.
    pub unhandled: bool,
}

impl<'r> FromRow<'r, PgRow> for LockedExceptionRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("projectId")?,
            primary_entity_id: row.try_get("primaryEntityId")?,
            merged_into_id: row.try_get("mergedIntoId")?,
            former_fingerprint_of_id: row.try_get("formerFingerprintOfId")?,
            occurance_count: row.try_get("occuranceCount")?,
            first_seen_at: row.try_get("firstSeenAt")?,
            last_seen_at: row.try_get("lastSeenAt")?,
            first_seen_in_release: row.try_get("firstSeenInRelease")?,
            last_seen_in_release: row.try_get("lastSeenInRelease")?,
            unhandled: row.try_get("unhandled")?,
        })
    }
}

/// What a survivor takes in from the exceptions merged into it, or an exception takes back
/// when it is unmerged (Node's `ExceptionTakeIn`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ExceptionTakeIn {
    /// The occurrences.
    pub occurance_count: i32,
    /// The earliest first seen.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// The latest last seen.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// The release of the earliest first seen.
    pub first_seen_in_release: Option<String>,
    /// The release of the latest last seen.
    pub last_seen_in_release: Option<String>,
    /// Whether any was unhandled.
    pub unhandled: bool,
}

impl ExceptionTakeIn {
    /// Adds `row`'s count and seen times (Node's `takeIn`).
    pub fn fold_row(&mut self, row: &LockedExceptionRow) {
        self.occurance_count = self
            .occurance_count
            .saturating_add(row.occurance_count.max(0));
        self.unhandled = self.unhandled || row.unhandled;
        if let Some(first) = row.first_seen_at {
            if self.first_seen_at.is_none_or(|cur| first < cur) {
                self.first_seen_at = Some(first);
                if let Some(ref rel) = row.first_seen_in_release {
                    if !rel.is_empty() {
                        self.first_seen_in_release = Some(rel.clone());
                    }
                }
            }
        }
        if let Some(last) = row.last_seen_at {
            if self.last_seen_at.is_none_or(|cur| last > cur) {
                self.last_seen_at = Some(last);
                if let Some(ref rel) = row.last_seen_in_release {
                    if !rel.is_empty() {
                        self.last_seen_in_release = Some(rel.clone());
                    }
                }
            }
        }
    }
}

/// What became of one exception a merge named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionMergeOutcome {
    /// Merged now.
    Merged,
    /// Merged into the survivor already.
    AlreadyMerged,
}

impl ExceptionMergeOutcome {
    /// As the merge route answers it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::AlreadyMerged => "already-merged",
        }
    }
}

/// One exception a merge named, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedException {
    /// Its id, as stored.
    pub telemetry_exception_id: String,
    /// What became of it.
    pub outcome: ExceptionMergeOutcome,
}

/// What a merge did (Node's `ExceptionMergeResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionMergeResult {
    /// The survivor's id, as stored.
    pub telemetry_exception_id: String,
    /// Each exception named, in the order named.
    pub merged: Vec<MergedException>,
    /// Every exception the merge moved, from what it was merged into before (none for the ones
    /// named) to the survivor: the ones named and those merged into them that came along.
    pub moved: Vec<MovedException>,
}

impl ExceptionMergeResult {
    /// Whether anything was merged now.
    pub fn merged_any(&self) -> bool {
        self.merged
            .iter()
            .any(|entry| entry.outcome == ExceptionMergeOutcome::Merged)
    }
}

/// One exception a merge moved (Node's `ExceptionMergedIntoChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedException {
    /// Its project.
    pub project_id: String,
    /// Its id.
    pub telemetry_exception_id: String,
    /// What it was merged into before, if anything.
    pub from: Option<String>,
    /// What it is merged into now.
    pub to: String,
}

/// Why a merge did not happen.
#[derive(Debug, thiserror::Error)]
pub enum ExceptionMergeError {
    /// The merge asked for cannot be made: said in the words the merge route answers with.
    #[error("{0}")]
    Refused(String),
    /// The database failed.
    #[error("TelemetryException merge: {0}")]
    Database(#[from] sqlx::Error),
}

fn refused(message: &str) -> ExceptionMergeError {
    ExceptionMergeError::Refused(message.to_string())
}

fn same_id(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

/// Writes one entry of an exception's timeline. Never fails: the change it records has landed
/// already, so an entry that cannot be written is logged and left.
pub async fn record_exception_activity(
    pool: &PgPool,
    project_id: &str,
    exception_id: &str,
    activity_type: &str,
    actor: &MergeActor<'_>,
    related_id: Option<&str>,
) {
    let valid_related = related_id.filter(|r| Uuid::parse_str(r).is_ok());
    if let Err(err) = sqlx::query(
        r#"INSERT INTO "TelemetryExceptionActivity" (
               "projectId", "telemetryExceptionId", "activityType",
               "userId", "relatedTelemetryExceptionId",
               "version", "isAssigneeNotified", "createdByActorType"
           )
           VALUES ($1::uuid, $2::uuid, $3, $4::uuid, $5::uuid, 1, true, $6)"#,
    )
    .bind(project_id)
    .bind(exception_id)
    .bind(activity_type)
    .bind(actor.valid_user())
    .bind(valid_related)
    .bind(actor.actor_type)
    .execute(pool)
    .await
    {
        tracing::warn!(
            telemetry_exception_id = %exception_id,
            activity_type,
            error = %err,
            "Could not record the exception's activity"
        );
    }
}

/// Merges `merged_ids` into `survivor_id`, in one transaction that locks every row it reads in
/// the order the ingest upsert locks them, then writes each timeline's entries, credited to
/// `actor`. The caller has made sure `actor` may edit every exception named, in their project
/// and service: this checks only what the rows themselves say.
pub async fn merge_exceptions(
    pool: &PgPool,
    survivor_id: &str,
    merged_ids: &[String],
    actor: MergeActor<'_>,
) -> Result<ExceptionMergeResult, ExceptionMergeError> {
    if merged_ids.is_empty() {
        return Err(refused("Name the exceptions to merge"));
    }
    if merged_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(survivor_id))
    {
        return Err(refused("An exception cannot be merged into itself"));
    }

    let mut all_ids = Vec::with_capacity(merged_ids.len() + 1);
    all_ids.push(survivor_id.to_string());
    all_ids.extend(merged_ids.iter().cloned());

    let merged_by = actor.valid_user();
    let mut tx = pool.begin().await?;

    let lock_sql = format!(
        r#"{LOCKED_ROW_SELECT}
           WHERE ("_id" = ANY($1::uuid[]) OR "mergedIntoTelemetryExceptionId" = ANY($2::uuid[]))
             AND "deletedAt" IS NULL
           ORDER BY "projectId", "primaryEntityId", "fingerprint"
           FOR UPDATE"#
    );
    let rows: Vec<LockedExceptionRow> = sqlx::query_as(sqlx::AssertSqlSafe(lock_sql))
        .bind(&all_ids)
        .bind(merged_ids)
        .fetch_all(&mut *tx)
        .await?;

    let Some(survivor) = rows
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(survivor_id))
        .cloned()
    else {
        return Err(refused("Exception not found"));
    };

    if survivor.former_fingerprint_of_id.is_some() {
        return Err(refused(
            "A former fingerprint row cannot be merged directly.",
        ));
    }
    if survivor.merged_into_id.is_some() {
        return Err(refused(
            "This exception was merged into another one. Merge into that one instead.",
        ));
    }

    let mut taken_in = ExceptionTakeIn::default();
    let mut merged = Vec::with_capacity(merged_ids.len());
    let mut moved: Vec<MovedException> = Vec::new();
    // What the merge did, for each exception's timeline, once it commits.
    let mut activity: Vec<Activity> = Vec::new();

    for mid in merged_ids {
        let Some(row) = rows.iter().find(|r| r.id.eq_ignore_ascii_case(mid)) else {
            return Err(refused("Exception not found"));
        };
        if row.former_fingerprint_of_id.is_some() {
            return Err(refused(
                "A former fingerprint row cannot be merged directly.",
            ));
        }
        if !row.project_id.eq_ignore_ascii_case(&survivor.project_id)
            || !row
                .primary_entity_id
                .eq_ignore_ascii_case(&survivor.primary_entity_id)
        {
            return Err(refused(
                "Only exceptions of the same service can be merged.",
            ));
        }
        if let Some(ref existing_target) = row.merged_into_id {
            if existing_target.eq_ignore_ascii_case(&survivor.id) {
                merged.push(MergedException {
                    telemetry_exception_id: row.id.clone(),
                    outcome: ExceptionMergeOutcome::AlreadyMerged,
                });
                continue;
            }
            return Err(refused(
                "One of these exceptions is already merged into another exception.",
            ));
        }

        // The ones merged into it move to the survivor, counts and all.
        let members: Vec<&LockedExceptionRow> = rows
            .iter()
            .filter(|m| same_id(m.merged_into_id.as_deref(), Some(&row.id)))
            .collect();
        let members_count: i32 = members
            .iter()
            .map(|m| m.occurance_count.max(0))
            .fold(0i32, i32::saturating_add);

        // Its whole count: its own, and its members' that come along.
        taken_in.fold_row(row);

        sqlx::query(
            r#"UPDATE "TelemetryException"
               SET "mergedIntoTelemetryExceptionId" = $1::uuid,
                   "mergedAt" = now(),
                   "mergedByUserId" = $2::uuid,
                   "occuranceCount" = GREATEST(0, COALESCE("occuranceCount", 0) - $3),
                   "updatedAt" = now()
               WHERE "_id" = $4::uuid"#,
        )
        .bind(&survivor.id)
        .bind(merged_by)
        .bind(members_count)
        .bind(&row.id)
        .execute(&mut *tx)
        .await?;

        if !members.is_empty() {
            sqlx::query(
                r#"UPDATE "TelemetryException"
                   SET "mergedIntoTelemetryExceptionId" = $1::uuid,
                       "updatedAt" = now()
                   WHERE "mergedIntoTelemetryExceptionId" = $2::uuid
                     AND "deletedAt" IS NULL"#,
            )
            .bind(&survivor.id)
            .bind(&row.id)
            .execute(&mut *tx)
            .await?;
        }

        merged.push(MergedException {
            telemetry_exception_id: row.id.clone(),
            outcome: ExceptionMergeOutcome::Merged,
        });

        // On the survivor: this one was merged in. On it and on the ones that came along with
        // it: they are merged into the survivor now. A member that only keeps an exception's
        // former fingerprint moves with it, unseen: it is part of that exception, not one
        // anybody merged.
        activity.push(Activity {
            project_id: survivor.project_id.clone(),
            exception_id: survivor.id.clone(),
            activity_type: "Merged",
            related_id: row.id.clone(),
        });
        for moving in std::iter::once(row).chain(
            members
                .iter()
                .copied()
                .filter(|member| member.former_fingerprint_of_id.is_none()),
        ) {
            activity.push(Activity {
                project_id: moving.project_id.clone(),
                exception_id: moving.id.clone(),
                activity_type: "MergedInto",
                related_id: survivor.id.clone(),
            });
            moved.push(MovedException {
                project_id: moving.project_id.clone(),
                telemetry_exception_id: moving.id.clone(),
                from: moving.merged_into_id.clone(),
                to: survivor.id.clone(),
            });
        }
    }

    let result = ExceptionMergeResult {
        telemetry_exception_id: survivor.id.clone(),
        merged,
        moved,
    };

    if result.merged_any() {
        let first_rel = taken_in.first_seen_in_release.as_deref().unwrap_or("");
        let last_rel = taken_in.last_seen_in_release.as_deref().unwrap_or("");
        sqlx::query(
            r#"UPDATE "TelemetryException"
               SET "occuranceCount" = COALESCE("occuranceCount", 0) + $1,
                   "firstSeenInRelease" = CASE
                     WHEN $2::text <> '' AND ("firstSeenAt" IS NULL OR ($3::timestamptz IS NOT NULL AND $3::timestamptz < "firstSeenAt"))
                       THEN $2::text
                     ELSE "firstSeenInRelease"
                   END,
                   "lastSeenInRelease" = CASE
                     WHEN $4::text <> '' AND ("lastSeenAt" IS NULL OR ($5::timestamptz IS NOT NULL AND $5::timestamptz > "lastSeenAt"))
                       THEN $4::text
                     ELSE "lastSeenInRelease"
                   END,
                   "firstSeenAt" = LEAST("firstSeenAt", $3::timestamptz),
                   "lastSeenAt" = GREATEST("lastSeenAt", $5::timestamptz),
                   "unhandled" = COALESCE("unhandled", false) OR $6::boolean,
                   "updatedAt" = now()
               WHERE "_id" = $7::uuid"#,
        )
        .bind(taken_in.occurance_count)
        .bind(first_rel)
        .bind(taken_in.first_seen_at)
        .bind(last_rel)
        .bind(taken_in.last_seen_at)
        .bind(taken_in.unhandled)
        .bind(&survivor.id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    for entry in &activity {
        record_exception_activity(
            pool,
            &entry.project_id,
            &entry.exception_id,
            entry.activity_type,
            &actor,
            Some(&entry.related_id),
        )
        .await;
    }

    Ok(result)
}

/// One entry a merge writes on a timeline once it commits.
#[derive(Debug)]
struct Activity {
    project_id: String,
    exception_id: String,
    activity_type: &'static str,
    related_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    #[test]
    fn merge_actor_outcome_and_take_in_fold_cover_all_branches() {
        let uid = Uuid::new_v4().to_string();
        assert_eq!(
            MergeActor::person(Some(&uid)).valid_user(),
            Some(uid.as_str())
        );
        assert_eq!(MergeActor::person(Some("bad-uuid")).valid_user(), None);
        assert_eq!(MergeActor::oneuptime().actor_type, "System");
        assert_eq!(ExceptionMergeOutcome::Merged.as_str(), "merged");
        assert_eq!(
            ExceptionMergeOutcome::AlreadyMerged.as_str(),
            "already-merged"
        );
        assert!(!same_id(Some("a"), None));
        assert!(same_id(Some("AbC"), Some("abc")));

        let t1 = Utc::now() - ChronoDuration::hours(2);
        let t2 = Utc::now();
        let mut take_in = ExceptionTakeIn::default();
        let row1 = LockedExceptionRow {
            id: "1".to_string(),
            project_id: "p".to_string(),
            primary_entity_id: "s".to_string(),
            merged_into_id: None,
            former_fingerprint_of_id: None,
            occurance_count: 5,
            first_seen_at: Some(t2),
            last_seen_at: Some(t1),
            first_seen_in_release: Some("2.0".to_string()),
            last_seen_in_release: Some("1.0".to_string()),
            unhandled: false,
        };
        let row2 = LockedExceptionRow {
            id: "2".to_string(),
            occurance_count: 3,
            first_seen_at: Some(t1),
            last_seen_at: Some(t2),
            first_seen_in_release: Some("1.0".to_string()),
            last_seen_in_release: Some("2.0".to_string()),
            unhandled: true,
            ..row1.clone()
        };
        take_in.fold_row(&row1);
        take_in.fold_row(&row2);
        assert_eq!(take_in.occurance_count, 8);
        assert_eq!(take_in.first_seen_in_release.as_deref(), Some("1.0"));
        assert_eq!(take_in.last_seen_in_release.as_deref(), Some("2.0"));
        assert!(take_in.unhandled);
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_exception(
        pool: &PgPool,
        id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        fingerprint: &str,
        count: i32,
        merged_into: Option<Uuid>,
        former_of: Option<Uuid>,
        first_rel: Option<&str>,
        last_rel: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"INSERT INTO "TelemetryException"
               ("_id", "projectId", "primaryEntityId", "fingerprint", "errorClass", "errorClassSource",
                "occuranceCount", "isResolved", "isArchived", "unhandled",
                "mergedIntoTelemetryExceptionId", "formerFingerprintOfTelemetryExceptionId",
                "firstSeenAt", "lastSeenAt", "firstSeenInRelease", "lastSeenInRelease",
                "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 'Error', 'Derived', $5, FALSE, FALSE, TRUE,
                       $6, $7, NOW() - INTERVAL '1 hour', NOW(), $8, $9, 1, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(service_id)
        .bind(fingerprint)
        .bind(count)
        .bind(merged_into)
        .bind(former_of)
        .bind(first_rel)
        .bind(last_rel)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    #[tokio::test]
    async fn merge_exceptions_handles_refusals_transitive_members_and_idempotency(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let svc_a = Uuid::new_v4();
        let svc_b = Uuid::new_v4();
        let user_id = Uuid::new_v4().to_string();

        let survivor = Uuid::new_v4();
        let target = Uuid::new_v4();
        let child_regular = Uuid::new_v4();
        let child_former = Uuid::new_v4();
        let other_svc = Uuid::new_v4();
        let other_survivor = Uuid::new_v4();
        let merged_elsewhere = Uuid::new_v4();

        insert_exception(
            &pool,
            survivor,
            project_id,
            svc_a,
            "fp-surv",
            10,
            None,
            None,
            Some("1.5"),
            Some("1.5"),
        )
        .await?;
        insert_exception(
            &pool,
            target,
            project_id,
            svc_a,
            "fp-target",
            7,
            None,
            None,
            Some("1.0"),
            Some("2.0"),
        )
        .await?;
        insert_exception(
            &pool,
            child_regular,
            project_id,
            svc_a,
            "fp-child",
            2,
            Some(target),
            None,
            None,
            None,
        )
        .await?;
        insert_exception(
            &pool,
            child_former,
            project_id,
            svc_a,
            "fp-former",
            1,
            Some(target),
            Some(target),
            None,
            None,
        )
        .await?;
        insert_exception(
            &pool,
            other_svc,
            project_id,
            svc_b,
            "fp-other-svc",
            1,
            None,
            None,
            None,
            None,
        )
        .await?;
        insert_exception(
            &pool,
            other_survivor,
            project_id,
            svc_a,
            "fp-other-surv",
            1,
            None,
            None,
            None,
            None,
        )
        .await?;
        insert_exception(
            &pool,
            merged_elsewhere,
            project_id,
            svc_a,
            "fp-elsewhere",
            1,
            Some(other_survivor),
            None,
            None,
            None,
        )
        .await?;

        let actor = MergeActor::person(Some(&user_id));

        // Refusal cases: empty, self, missing survivor, former survivor, merged survivor,
        // missing target, former target, cross-service, already merged elsewhere.
        assert!(merge_exceptions(&pool, &survivor.to_string(), &[], actor)
            .await
            .is_err());
        assert!(
            merge_exceptions(&pool, &survivor.to_string(), &[survivor.to_string()], actor)
                .await
                .is_err()
        );
        assert!(merge_exceptions(
            &pool,
            &Uuid::new_v4().to_string(),
            &[target.to_string()],
            actor
        )
        .await
        .is_err());
        assert!(merge_exceptions(
            &pool,
            &child_former.to_string(),
            &[target.to_string()],
            actor
        )
        .await
        .is_err());
        assert!(merge_exceptions(
            &pool,
            &merged_elsewhere.to_string(),
            &[target.to_string()],
            actor
        )
        .await
        .is_err());
        assert!(merge_exceptions(
            &pool,
            &survivor.to_string(),
            &[Uuid::new_v4().to_string()],
            actor
        )
        .await
        .is_err());
        assert!(merge_exceptions(
            &pool,
            &survivor.to_string(),
            &[child_former.to_string()],
            actor
        )
        .await
        .is_err());
        assert!(merge_exceptions(
            &pool,
            &survivor.to_string(),
            &[other_svc.to_string()],
            actor
        )
        .await
        .is_err());
        assert!(merge_exceptions(
            &pool,
            &survivor.to_string(),
            &[merged_elsewhere.to_string()],
            actor
        )
        .await
        .is_err());

        // Real merge moves target + child_regular (visible) + child_former (unseen).
        let res =
            merge_exceptions(&pool, &survivor.to_string(), &[target.to_string()], actor).await?;
        assert!(res.merged_any());
        assert_eq!(res.merged.len(), 1);
        assert_eq!(res.merged[0].outcome, ExceptionMergeOutcome::Merged);
        assert_eq!(res.moved.len(), 2);

        // Merging target again into survivor is idempotent (AlreadyMerged).
        let again =
            merge_exceptions(&pool, &survivor.to_string(), &[target.to_string()], actor).await?;
        assert!(!again.merged_any());
        assert_eq!(
            again.merged[0].outcome,
            ExceptionMergeOutcome::AlreadyMerged
        );

        // Activity error logging path with invalid UUIDs does not panic.
        record_exception_activity(
            &pool,
            "not-a-uuid",
            "not-a-uuid",
            "Merged",
            &MergeActor::oneuptime(),
            None,
        )
        .await;
        Ok(())
    }
}

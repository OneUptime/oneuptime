//! The version a database is migrated to (`GlobalConfig.lastMigratedVersion`),
//! read and written as the Node release's `MigratedVersion` reads and
//! writes it (`Server/Utils/Database/MigratedVersion.ts`): read before
//! anything is migrated, to refuse an upgrade that skips a major version,
//! and written once the data migrations are through.

use sqlx::PgPool;
use uuid::Uuid;

/// A version's parts, as the Node release's `MigratedVersion` reads them
/// (`/^(\d+)\.(\d+)(?:\.(\d+))?/` after an `enterprise-` and a `v`):
/// "18.3.0", "18.3", "v18.3.0" and "enterprise-18.3.0" are [18, 3, 0];
/// "release", "unknown" and the like have none.
pub fn parse_version_parts(version: Option<&str>) -> Option<[u64; 3]> {
    let text = version?.trim();
    let text = text.strip_prefix("enterprise-").unwrap_or(text);
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let (major, rest) = leading_number(text)?;
    let (minor, rest) = leading_number(rest.strip_prefix('.')?)?;
    let patch = rest
        .strip_prefix('.')
        .and_then(leading_number)
        .map_or(0, |(patch, _)| patch);
    (major > 0).then_some([major, minor, patch])
}

/// The number `text` starts with, and what follows it.
fn leading_number(text: &str) -> Option<(u64, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    Some((text[..end].parse().ok()?, &text[end..]))
}

/// Whether `version` is newer than `than` (any version is newer than none).
pub fn is_newer(version: Option<&str>, than: Option<&str>) -> bool {
    match (parse_version_parts(version), parse_version_parts(than)) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(parts), Some(than)) => parts > than,
    }
}

/// The version the database is migrated to, as stored (`queryStored`).
async fn query_stored(pool: &PgPool) -> Result<Option<String>, sqlx::Error> {
    let version: Option<Option<String>> = sqlx::query_scalar(
        "SELECT \"lastMigratedVersion\" AS \"version\" FROM \"GlobalConfig\" WHERE \"_id\" = $1",
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    Ok(version.flatten())
}

/// A stored version, trimmed, or none when it is blank (`trimmed`).
fn trimmed(version: Option<&str>) -> Option<String> {
    version
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(str::to_string)
}

/// The version the database is migrated to: none on a new database, or
/// when it cannot be read, which is logged.
pub async fn read_migrated_version(pool: &PgPool) -> Option<String> {
    match query_stored(pool).await {
        Ok(version) => trimmed(version.as_deref()),
        Err(err) => {
            // The table (a new database) or the column (an older one) is not there yet.
            let not_there_yet = matches!(
                &err,
                sqlx::Error::Database(db) if matches!(db.code().as_deref(), Some("42P01" | "42703"))
            );
            if !not_there_yet {
                tracing::warn!("could not read the version this database is migrated to, so whether this upgrade skips a major version is not checked: {err}");
            }
            None
        }
    }
}

/// Records `version` as the one the database is migrated to, if it is
/// newer than the one recorded now (`MigratedVersion.record`); a failure
/// is logged, never returned. Whether it was written.
pub async fn record_migrated_version(pool: &PgPool, version: &str) -> bool {
    if parse_version_parts(Some(version)).is_none() {
        return false;
    }
    let written = async {
        let stored = query_stored(pool).await?;
        if !is_newer(Some(version), trimmed(stored.as_deref()).as_deref()) {
            return Ok(false);
        }
        // Compared with the value as stored, not as trimmed: a padded or
        // blank record is replaced like any other (#13976).
        sqlx::query(
            "UPDATE \"GlobalConfig\" SET \"lastMigratedVersion\" = $1 WHERE \"_id\" = $2 AND \"lastMigratedVersion\" IS NOT DISTINCT FROM $3",
        )
        .bind(version)
        .bind(Uuid::nil())
        .bind(stored)
        .execute(pool)
        .await
        .map(|done| done.rows_affected() > 0)
    }
    .await;
    match written {
        Ok(written) => written,
        Err(err) => {
            tracing::warn!(
                "Could not record {version} as the version this database is migrated to: {err}"
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestResult;
    use ou_testkit::TestPgDatabase;

    #[tokio::test]
    async fn the_migrated_version_is_read_and_written_with_care() -> TestResult {
        ou_testkit::trace_everything();
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        // No GlobalConfig yet: none, quietly.
        assert_eq!(read_migrated_version(&pool).await, None);
        // A GlobalConfig without the column: none, quietly; writing to it is only logged.
        sqlx::query("CREATE TABLE \"GlobalConfig\" (\"_id\" uuid)")
            .execute(&pool)
            .await?;
        assert_eq!(read_migrated_version(&pool).await, None);
        assert!(!record_migrated_version(&pool, "18.8.0").await);

        sqlx::query("ALTER TABLE \"GlobalConfig\" ADD COLUMN \"lastMigratedVersion\" varchar")
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO \"GlobalConfig\" VALUES ($1, ' 18.8.0 ')")
            .bind(Uuid::nil())
            .execute(&pool)
            .await?;
        assert_eq!(
            read_migrated_version(&pool).await.as_deref(),
            Some("18.8.0")
        );
        // Never an older version, or none, over a newer one, padded or not.
        assert!(!record_migrated_version(&pool, "18.7.0").await);
        assert!(!record_migrated_version(&pool, "18.8.0").await);
        assert!(!record_migrated_version(&pool, "unknown").await);
        // A padded record is replaced like any other (#13976).
        assert!(record_migrated_version(&pool, "18.9.0").await);
        assert_eq!(
            read_migrated_version(&pool).await.as_deref(),
            Some("18.9.0")
        );
        // So is a blank one, which reads as none.
        for blank in ["", "   "] {
            sqlx::query("UPDATE \"GlobalConfig\" SET \"lastMigratedVersion\" = $1")
                .bind(blank)
                .execute(&pool)
                .await?;
            assert_eq!(read_migrated_version(&pool).await, None);
            assert!(record_migrated_version(&pool, "18.9.0").await);
            assert_eq!(
                read_migrated_version(&pool).await.as_deref(),
                Some("18.9.0")
            );
        }

        // Any other failure: logged, and none.
        pool.close().await;
        assert_eq!(read_migrated_version(&pool).await, None);
        Ok(())
    }

    #[test]
    fn versions_are_read_as_the_node_release_reads_them() {
        assert_eq!(parse_version_parts(Some("18.3.0")), Some([18, 3, 0]));
        assert_eq!(parse_version_parts(Some(" 18.3 ")), Some([18, 3, 0]));
        assert_eq!(parse_version_parts(Some("v18.3.2")), Some([18, 3, 2]));
        assert_eq!(parse_version_parts(Some("V7.0.1")), Some([7, 0, 1]));
        assert_eq!(
            parse_version_parts(Some("enterprise-18.3.0")),
            Some([18, 3, 0])
        );
        assert_eq!(parse_version_parts(Some("18.3.4-rc.1")), Some([18, 3, 4]));
        assert_eq!(parse_version_parts(Some("18.3rc.4")), Some([18, 3, 0]));
        assert_eq!(parse_version_parts(Some("18.x")), None);
        assert_eq!(parse_version_parts(Some("0.3.0")), None);
        assert_eq!(parse_version_parts(Some("release")), None);
        assert_eq!(parse_version_parts(Some("unknown")), None);
        assert_eq!(parse_version_parts(Some("")), None);
        assert_eq!(parse_version_parts(Some("18")), None);
        assert_eq!(parse_version_parts(None), None);
    }

    #[test]
    fn newer_compares_every_part() {
        assert!(is_newer(Some("18.8.0"), Some("18.7.9")));
        assert!(is_newer(Some("19.0.0"), Some("18.9.9")));
        assert!(is_newer(Some("18.8.1"), Some("18.8.0")));
        assert!(!is_newer(Some("18.8.0"), Some("18.8.0")));
        assert!(!is_newer(Some("18.7.0"), Some("18.8.0")));
        assert!(is_newer(Some("18.8.0"), None));
        assert!(is_newer(Some("18.8.0"), Some("unknown")));
        assert!(!is_newer(Some("unknown"), None));
    }
}

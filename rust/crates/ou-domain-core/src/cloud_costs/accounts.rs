//! The accounts a connection reaches, kept as `CloudAccount` rows (Node's
//! `CloudConnectionLanes.keepAccounts` and `CloudAccountService.recordAccountsSeen`): each
//! found or created - named the first time after what its cloud calls it, else its id - linked
//! to the connection when no other connection reads it, and marked seen. A new account's
//! timeline starts with how it came to OneUptime. One account's failure is logged and never
//! stops the others.
//!
//! And what the reads of costs need of the project's rows: its accounts of a cloud, by their
//! id in it, and the tags OneUptime holds for the resources a cost may be billed to.

use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// A column of short text holds no more than this (`ColumnLength.ShortText`).
const SHORT_TEXT: usize = 100;

/// The most rows a query of the project's accounts or resources reads (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

/// The color of an account's first line on its timeline (`Blue500`).
const CREATED_COLOR: &str = "#3b82f6";

/// What an account is called on a timeline, by its cloud (`AI_RESOURCE_TYPE_INFO`).
pub fn account_noun(provider: &str) -> &'static str {
    match provider {
        "aws" => "AWS account",
        "azure" => "Azure subscription",
        "gcp" => "Google Cloud project",
        _ => "Cloud account",
    }
}

/// One of the project's accounts of a cloud, as the reads of costs use it.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountRow {
    /// The `CloudAccount` row.
    pub id: Uuid,
    /// Its id in its cloud.
    pub account_id: String,
    /// Its costs at a glance, as the last read wrote them.
    pub cost_summary: Option<Value>,
    /// Its ways to spend less at a glance, as the last read wrote them.
    pub savings_summary: Option<Value>,
}

/// `loadAccountRows`: the project's accounts of this cloud, by their id in it (lower case).
pub async fn load_account_rows(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
) -> Result<HashMap<String, AccountRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "accountId", "costSummary", "savingsSummary" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "provider" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(provider)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let mut accounts = HashMap::new();
    for row in rows {
        let account_id: String = row.try_get("accountId")?;
        let key = account_id.trim().to_lowercase();
        if key.is_empty() {
            continue;
        }
        accounts.insert(
            key,
            AccountRow {
                id: row.try_get("_id")?,
                account_id,
                cost_summary: row.try_get("costSummary")?,
                savings_summary: row.try_get("savingsSummary")?,
            },
        );
    }
    Ok(accounts)
}

/// Who an account was found by: the connection, for its first line on its timeline.
#[derive(Debug, Clone)]
pub struct Finder<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// What the connection is called.
    pub connection_name: &'a str,
    /// `aws`, `azure` or `gcp`.
    pub provider: &'a str,
    /// The dashboard's address, for the account's link.
    pub base_url: &'a str,
}

fn short(text: &str) -> String {
    text.chars().take(SHORT_TEXT).collect()
}

/// "☁️ OneUptime found [AWS account prod](...) when the cloud connection **prod-read** first
/// read it." (`writeCreatedFeed`). Never fails the account it is about.
async fn write_created_feed(
    pool: &PgPool,
    finder: &Finder<'_>,
    cloud_account_id: Uuid,
    name: &str,
    now: DateTime<Utc>,
) {
    let url = format!(
        "{}/dashboard/{}/cloud/accounts/{cloud_account_id}",
        finder.base_url.trim_end_matches('/'),
        finder.project_id
    );
    let noun = account_noun(finder.provider);
    let label = if name.is_empty() {
        noun.to_string()
    } else {
        format!("{noun} {name}")
    };
    let link = FeedMarkdown::link(MarkdownArg::Text(&label), &url);
    let connection_name = finder.connection_name.trim();
    let line = if connection_name.is_empty() {
        FeedMarkdown::builder()
            .lit("☁️ OneUptime found ")
            .markdown(&link)
            .lit(" when a cloud connection first read it.")
            .build()
    } else {
        FeedMarkdown::builder()
            .lit("☁️ OneUptime found ")
            .markdown(&link)
            .lit(" when the cloud connection **")
            .text(connection_name)
            .lit("** first read it.")
            .build()
    };
    let written = sqlx::query(
        r#"INSERT INTO "CloudAccountFeed"
           ("_id", "version", "projectId", "cloudAccountId", "feedInfoInMarkdown",
            "cloudAccountFeedEventType", "displayColor", "postedAt", "createdAt", "updatedAt",
            "createdByActorType")
           VALUES ($1, 1, $2, $3, $4, 'CloudAccountCreated', $5, $6, $6, $6, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(finder.project_id)
    .bind(cloud_account_id)
    .bind(line.as_str())
    .bind(CREATED_COLOR)
    .bind(now)
    .execute(pool)
    .await;
    if let Err(error) = written {
        tracing::error!(
            "CloudAccountService: could not record how cloud account {cloud_account_id} was added: {error}"
        );
    }
}

async fn find_account(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    account_id: &str,
) -> Result<Option<(Uuid, Option<String>, Option<Uuid>)>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "providerAccountName", "cloudConnectionId" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "provider" = $2 AND LOWER("accountId") = LOWER($3)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(provider)
    .bind(account_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok((
            row.try_get("_id")?,
            row.try_get("providerAccountName")?,
            row.try_get("cloudConnectionId")?,
        ))
    })
    .transpose()
}

/// One account seen: found, or created and its timeline started; then marked seen, its
/// cloud's name kept, taken by the connection when no other reads it, and marked listed in full
/// when the inventory listed it to its last page now (`listedInFullAt`, `inventoryListedAt`).
async fn record_account_seen(
    pool: &PgPool,
    finder: &Finder<'_>,
    account_id: &str,
    provider_name: &str,
    listed_in_full_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    let found = find_account(pool, finder.project_id, finder.provider, account_id).await?;
    let (id, kept_name, connection) = match found {
        Some(found) => found,
        None => {
            let name = short(if provider_name.is_empty() {
                account_id
            } else {
                provider_name
            });
            let created: Option<Uuid> = sqlx::query_scalar(
                r#"INSERT INTO "CloudAccount"
                   ("_id", "version", "projectId", "provider", "accountId", "name",
                    "cloudConnectionId", "providerAccountName", "lastSeenAt",
                    "inventoryListedAt", "createdAt", "updatedAt", "createdByActorType")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $8, $8, 'System')
                   ON CONFLICT DO NOTHING
                   RETURNING "_id""#,
            )
            .bind(Uuid::new_v4())
            .bind(finder.project_id)
            .bind(finder.provider)
            .bind(account_id)
            .bind(&name)
            .bind(finder.connection_id)
            .bind((!provider_name.is_empty()).then(|| short(provider_name)))
            .bind(now)
            .bind(listed_in_full_at)
            .fetch_optional(pool)
            .await?;
            match created {
                Some(id) => {
                    write_created_feed(pool, finder, id, &name, now).await;
                    (id, None, Some(finder.connection_id))
                }
                // Two reads at once: the unique index let the other insert win.
                None => find_account(pool, finder.project_id, finder.provider, account_id)
                    .await?
                    .ok_or(sqlx::Error::RowNotFound)?,
            }
        }
    };
    let new_name = (!provider_name.is_empty() && kept_name.as_deref() != Some(provider_name))
        .then(|| short(provider_name));
    sqlx::query(
        r#"UPDATE "CloudAccount"
           SET "lastSeenAt" = $2,
               "providerAccountName" = COALESCE($3, "providerAccountName"),
               "cloudConnectionId" = COALESCE("cloudConnectionId", $4),
               "inventoryListedAt" = COALESCE($5, "inventoryListedAt")
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(now)
    .bind(new_name)
    .bind(connection.is_none().then_some(finder.connection_id))
    .bind(listed_in_full_at)
    .execute(pool)
    .await?;
    Ok(id)
}

/// `keepAccounts`: the connection's accounts, kept - each found or created, named after what
/// its cloud calls it where the read said. Never fails: an account that cannot be kept is
/// logged. The accounts' ids in their cloud, each once.
pub async fn keep_accounts(
    pool: &PgPool,
    finder: &Finder<'_>,
    account_ids: &[String],
    names: &BTreeMap<String, String>,
    now: DateTime<Utc>,
) -> Vec<String> {
    keep_accounts_listed(pool, finder, account_ids, names, &[], now).await
}

/// [`keep_accounts`] after an inventory: each account it listed in full (`listed_in_full`, by
/// its id lower-cased) is marked listed now (`listedInFullAt`).
pub async fn keep_accounts_listed(
    pool: &PgPool,
    finder: &Finder<'_>,
    account_ids: &[String],
    names: &BTreeMap<String, String>,
    listed_in_full: &[String],
    now: DateTime<Utc>,
) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for account_id in account_ids
        .iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
    {
        if seen.iter().any(|kept| kept == account_id) {
            continue;
        }
        seen.push(account_id.to_string());
        let name = names
            .get(&account_id.to_lowercase())
            .map(|name| name.trim())
            .unwrap_or_default();
        let listed_at = listed_in_full
            .contains(&account_id.to_lowercase())
            .then_some(now);
        if let Err(error) =
            record_account_seen(pool, finder, account_id, name, listed_at, now).await
        {
            tracing::error!(
                "Cloud connection {}: account {account_id} could not be recorded: {error}",
                finder.connection_id
            );
        }
    }
    seen
}

/// The most entries of an account's lists of types and Regions kept
/// (`CLOUD_ACCOUNT_SUMMARY_MAX_ENTRIES`).
const ACCOUNT_SUMMARY_MAX_ENTRIES: usize = 50;

/// Counts by value, the most first then by name (`sortCounts`), at most
/// [`ACCOUNT_SUMMARY_MAX_ENTRIES`].
fn sorted_counts(counts: Vec<(String, i64)>, key: &str) -> Vec<Value> {
    let mut sums: Vec<(String, i64)> = Vec::new();
    for (value, count) in counts {
        let value = value.trim().to_string();
        if value.is_empty() || count <= 0 {
            continue;
        }
        match sums.iter_mut().find(|(known, _)| *known == value) {
            Some((_, total)) => *total += count,
            None => sums.push((value, count)),
        }
    }
    sums.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| crate::cloud_budgets::words::locale_order(&a.0, &b.0))
    });
    sums.into_iter()
        .take(ACCOUNT_SUMMARY_MAX_ENTRIES)
        .map(|(value, count)| serde_json::json!({ key: value, "count": count }))
        .collect()
}

/// `CloudAccountService.refreshSummary`: an account's live resources counted by the database,
/// by type and Region, kept on its row (`resourceCount`, `regionCount`, `resourceSummary`) for
/// its pages.
pub async fn refresh_account_summary(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    row_id: Uuid,
    account_id: &str,
) -> Result<(), sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT COALESCE("cloudResourceType", '') AS "type",
                  COALESCE("cloudRegion", '') AS "region",
                  COUNT(*)::bigint AS "count"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudProvider" = $2
             AND LOWER("cloudAccountId") = LOWER($3)
             AND "isArchived" = FALSE AND "deletedAt" IS NULL
           GROUP BY 1, 2"#,
    )
    .bind(project_id)
    .bind(provider)
    .bind(account_id)
    .fetch_all(pool)
    .await?;
    let mut total = 0i64;
    let mut by_type = Vec::new();
    let mut by_region = Vec::new();
    for row in rows {
        let count: i64 = row.try_get("count")?;
        if count <= 0 {
            continue;
        }
        total += count;
        by_type.push((row.try_get::<String, _>("type")?, count));
        by_region.push((row.try_get::<String, _>("region")?, count));
    }
    let types = sorted_counts(by_type, "type");
    let regions = sorted_counts(by_region, "region");
    let region_count = i64::try_from(regions.len()).unwrap_or(i64::MAX);
    sqlx::query(
        r#"UPDATE "CloudAccount"
           SET "resourceCount" = $2::int, "regionCount" = $3::int, "resourceSummary" = $4
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(row_id)
    .bind(total)
    .bind(region_count)
    .bind(serde_json::json!({
        "resourceCount": total,
        "types": types,
        "regions": regions,
    }))
    .execute(pool)
    .await?;
    Ok(())
}

/// A resource a cost may be billed to, and the tags OneUptime holds for it.
#[derive(Debug, Clone, PartialEq)]
pub struct TaggedResource {
    /// Its id in its cloud.
    pub provider_resource_id: String,
    /// Its tags.
    pub tags: BTreeMap<String, String>,
    /// Its Region, as OneUptime holds it: an Azure cost's own Region.
    pub region: String,
    /// The account it is in, as OneUptime holds it.
    pub account_id: String,
    /// Whether it is there still, not archived.
    pub is_live: bool,
}

fn read_tags(value: Option<Value>) -> BTreeMap<String, String> {
    let Some(Value::Object(map)) = value else {
        return BTreeMap::new();
    };
    map.into_iter()
        .filter(|(key, _)| !key.trim().is_empty())
        .map(|(key, value)| {
            let text = match value {
                Value::String(text) => text,
                Value::Null => String::new(),
                other => other.to_string(),
            };
            (key, text)
        })
        .collect()
}

/// `loadLinked` with the recently archived: the resource rows linked to the connection - the
/// ones it archived last first, so a live row's tags are the ones a cost of its resource takes.
pub async fn load_tagged_resources(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Vec<TaggedResource>, sqlx::Error> {
    let archived = sqlx::query(
        r#"SELECT "providerResourceId", "cloudTags", "cloudRegion", "cloudAccountId", "isArchived"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2
             AND "cloudResourceKind" = 'resource' AND "isArchived" = TRUE
             AND "deletedAt" IS NULL
           ORDER BY "archivedAt" DESC NULLS LAST
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(connection_id)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let live = sqlx::query(
        r#"SELECT "providerResourceId", "cloudTags", "cloudRegion", "cloudAccountId", "isArchived"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2
             AND "cloudResourceKind" = 'resource' AND "isArchived" = FALSE
             AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(connection_id)
    .fetch_all(pool)
    .await?;
    archived
        .iter()
        .chain(live.iter())
        .map(|row| {
            Ok(TaggedResource {
                provider_resource_id: row
                    .try_get::<Option<String>, _>("providerResourceId")?
                    .unwrap_or_default(),
                tags: read_tags(row.try_get("cloudTags")?),
                region: row
                    .try_get::<Option<String>, _>("cloudRegion")?
                    .unwrap_or_default(),
                account_id: row
                    .try_get::<Option<String>, _>("cloudAccountId")?
                    .unwrap_or_default(),
                is_live: !row.try_get::<bool, _>("isArchived")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_account_is_called_by_its_clouds_noun() {
        assert_eq!(account_noun("aws"), "AWS account");
        assert_eq!(account_noun("azure"), "Azure subscription");
        assert_eq!(account_noun("gcp"), "Google Cloud project");
        assert_eq!(account_noun("other"), "Cloud account");
        assert_eq!(short(&"x".repeat(150)).len(), SHORT_TEXT);
    }

    #[test]
    fn tags_read_as_text() {
        let tags = read_tags(Some(json!({"team": "web", "n": 3, "": "x", "z": null})));
        assert_eq!(tags.get("team").map(String::as_str), Some("web"));
        assert_eq!(tags.get("n").map(String::as_str), Some("3"));
        assert_eq!(tags.get("z").map(String::as_str), Some(""));
        assert!(!tags.contains_key(""));
        assert!(read_tags(Some(json!([1]))).is_empty());
        assert!(read_tags(None).is_empty());
    }
}

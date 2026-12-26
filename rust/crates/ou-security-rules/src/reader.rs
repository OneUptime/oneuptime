//! The project's watchlists as rules read them (`SecurityWatchlists.ts`): a list kept by hand or
//! read from an address by its values that have not expired, a list that follows a threat intel
//! feed by the feed's live indicators.

use ou_security::sigma::watchlists::{
    bind, definition_references, feed_indicator_types, name_key, split_values, SigmaWatchlist,
    SigmaWatchlists, WatchlistFeed,
};
use ou_security::sigma::{parse_definition, DetectionRuleDefinition, SigmaRuleIndex};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// `SecurityWatchlistSource.ThreatIntelFeed`.
const FROM_A_FEED: &str = "Threat Intel Feed";
const WATCHLISTS_UNREAD: &str = "The watchlists could not be read:";
const OTHER_RULES_UNREAD: &str = "The project's other detection rules could not be read:";
/// `SecurityEntityType.Other`.
const ANY_ENTITY: &str = "Other";

/// The project's watchlists named `names`, whatever their case, by the key of their name; of two
/// with one name, the first made (`SecurityWatchlists.load`).
///
/// # Errors
///
/// When PostgreSQL cannot be read.
pub async fn load_watchlists(
    pool: &PgPool,
    project_id: Uuid,
    names: &[String],
) -> Result<SigmaWatchlists, String> {
    let mut lists = SigmaWatchlists::new();
    let keys: Vec<String> = names
        .iter()
        .map(|name| name_key(name))
        .filter(|key| !key.is_empty())
        .collect();
    if keys.is_empty() {
        return Ok(lists);
    }
    let unread = |e: sqlx::Error| format!("{WATCHLISTS_UNREAD} {e}");
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "entityType", "source", "threatIntelFeedId"
           FROM "SecurityWatchlist"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("name") = ANY($2)
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(&keys)
    .fetch_all(pool)
    .await
    .map_err(unread)?;
    let mut kept_here: Vec<(Uuid, String)> = Vec::new();
    for row in rows {
        let text = |column: &str| {
            row.try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let (name, entity_type) = (text("name"), text("entityType"));
        let key = name_key(&name);
        if name.is_empty() || lists.contains_key(&key) {
            continue;
        }
        let entity_type = if entity_type.is_empty() {
            ANY_ENTITY.to_string()
        } else {
            entity_type
        };
        let mut list = SigmaWatchlist {
            name,
            entity_type,
            ..SigmaWatchlist::default()
        };
        if text("source") == FROM_A_FEED {
            let kinds = feed_indicator_types(&list.entity_type);
            let feed = row
                .try_get::<Option<Uuid>, _>("threatIntelFeedId")
                .ok()
                .flatten();
            list.feed = feed
                .filter(|_| !kinds.is_empty())
                .map(|feed| WatchlistFeed {
                    project_id: project_id.to_string(),
                    feed_id: feed.to_string(),
                    indicator_types: kinds.iter().map(|kind| (*kind).to_string()).collect(),
                });
        } else {
            let id: Uuid = row.try_get("_id").map_err(unread)?;
            kept_here.push((id, key.clone()));
        }
        lists.insert(key, list);
    }
    if kept_here.is_empty() {
        return Ok(lists);
    }
    let ids: Vec<Uuid> = kept_here.iter().map(|(id, _)| *id).collect();
    let items: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "securityWatchlistId", "value" FROM "SecurityWatchlistItem"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "securityWatchlistId" = ANY($2)
             AND "value" IS NOT NULL AND ("expiresAt" IS NULL OR "expiresAt" > NOW())
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(unread)?;
    let mut values: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
    for (list, value) in items {
        values.entry(list).or_default().push(value);
    }
    for (id, key) in kept_here {
        if let Some(list) = lists.get_mut(&key) {
            let values = values.get(&id).map(Vec::as_slice).unwrap_or_default();
            *list = SigmaWatchlist {
                name: std::mem::take(&mut list.name),
                ..split_values(values.iter().map(String::as_str), &list.entity_type)
            };
        }
    }
    Ok(lists)
}

/// Whether `error`, which a [`RuleReader`] gave, says that the database did not answer: nothing
/// is known of the rule then, which may be right as it is written.
pub fn is_unread(error: &str) -> bool {
    [WATCHLISTS_UNREAD, OTHER_RULES_UNREAD]
        .iter()
        .any(|unread| error.starts_with(unread))
}

/// Reads detection rules for one project, each watchlist and each other rule once however many
/// rules name it (`SecurityWatchlistReader`, `ProjectSigmaRules`).
#[derive(Debug)]
pub struct RuleReader<'a> {
    pool: &'a PgPool,
    project_id: Uuid,
    lists: SigmaWatchlists,
    /// The names looked for, found or not.
    looked_for: Vec<String>,
}

impl<'a> RuleReader<'a> {
    /// A reader of the project's rules.
    pub fn new(pool: &'a PgPool, project_id: Uuid) -> Self {
        Self {
            pool,
            project_id,
            lists: SigmaWatchlists::new(),
            looked_for: Vec::new(),
        }
    }

    /// A rule's YAML, with the project's other rules a correlation reads (`loadRuleDefinition`).
    ///
    /// # Errors
    ///
    /// What is wrong with it, or why the project's rules could not be read.
    pub async fn parse(
        &self,
        rule_id: Option<Uuid>,
        yaml: &str,
    ) -> Result<DetectionRuleDefinition, String> {
        let definition = parse_definition(yaml, None)?;
        match &definition {
            DetectionRuleDefinition::Correlation {
                unresolved_references,
                ..
            } if !unresolved_references.is_empty() => {}
            _ => return Ok(definition),
        }
        let others: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "sigmaRuleYaml" FROM "DetectionRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "_id" IS DISTINCT FROM $2
               ORDER BY "_id" ASC"#,
        )
        .bind(self.project_id)
        .bind(rule_id)
        .fetch_all(self.pool)
        .await
        .map_err(|e| format!("{OTHER_RULES_UNREAD} {e}"))?;
        let index = SigmaRuleIndex::of(others.iter().flatten().map(String::as_str));
        parse_definition(yaml, Some(&|reference| index.resolve(reference)))
    }

    /// The rule with the values of the watchlists it names (`SecurityWatchlistReader.bind`).
    ///
    /// # Errors
    ///
    /// When the project has no such list, or it cannot be read.
    pub async fn bind(
        &mut self,
        definition: DetectionRuleDefinition,
    ) -> Result<DetectionRuleDefinition, String> {
        let unread: Vec<String> = definition_references(&definition)
            .into_iter()
            .map(|(key, _)| key)
            .filter(|key| !self.looked_for.contains(key))
            .collect();
        if !unread.is_empty() {
            let read = load_watchlists(self.pool, self.project_id, &unread).await?;
            self.lists.extend(read);
            self.looked_for.extend(unread);
        }
        bind(definition, &self.lists)
    }
}

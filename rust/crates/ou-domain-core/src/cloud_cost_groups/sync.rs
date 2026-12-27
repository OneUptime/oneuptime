//! The groups of a view OneUptime makes, kept in step with the spend (`CloudCostViewSync`).
//!
//! A view made per tag value has a group for each value of its tag the costs carry - the
//! costliest first, as many as a view holds - and a view made per owner team a group for each
//! team that owns cloud resources, linked to the team. Each group's rule is OneUptime's ("Tag
//! team is payments", "Owner team is Payments"), and what it was made for is kept
//! (`CloudCostGroup.automaticKey`), so a value or a team never gets a second group. A value no
//! longer seen keeps its group and its history. A person may delete a group they do not want: the
//! view keeps what groups were made for, and one that is gone is made again only when a person
//! asks for it ([`DeletedGroups`]). OneUptime takes one away only when its view is made per
//! something else now, and only while it is nobody's (`super::grouping`).
//!
//! A view per tag value reads its tag's values over the whole of the cost history kept, and a
//! new value can only come with costs written - by a read of an account's costs, twice a day.
//! So the hourly job reads a view's values again only after a read of its project's costs, or
//! after a person changed the view since its groups were made, and reads each tag once per
//! project however many views ask for it.

use super::grouping::{read_groups, GroupOfView, MadePer, MadeSoFar, Standing};
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::cloud_cost::allocation::query::tag_values;
use ou_analytics_api::cloud_cost::allocation::split::MAX_GROUPS_PER_VIEW;
use ou_analytics_api::cloud_cost::allocation::AllocationReader;
use ou_analytics_api::cloud_cost::days::{CostWindow, CLOUD_COST_MAX_DAYS};
use ou_analytics_api::cloud_cost::numbers::locale_compare;
use ou_analytics_api::cloud_cost::reader::json_text;
use ou_analytics_api::cloud_cost::rules::rules_json;
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, DeleteBy, InteractionProps, PgService};
use ou_model_hooks::js;
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// How long after a read of costs began its rows may still land
/// (`CLOUD_COST_READ_SETTLE_MS`): each account's summary is stamped with the time its read
/// began, and written once the read has kept its rows. A read that began up to this long before
/// a view's groups were made may hold rows the make missed, so the next run reads again.
pub const COST_READ_SETTLES_IN: Duration = Duration::minutes(30);

/// Whether the hourly job reads a view per tag value's values again (`isCloudCostTagViewDue`):
/// never made yet; changed by a person since it was; or its project's costs read since - less
/// [`COST_READ_SETTLES_IN`], for a read still landing when they were made. A project whose
/// costs were never read has no values to read.
pub fn is_tag_view_due(
    groups_made_at: Option<DateTime<Utc>>,
    last_modified_at: Option<DateTime<Utc>>,
    costs_read_at: Option<DateTime<Utc>>,
) -> bool {
    let Some(made_at) = groups_made_at else {
        return true;
    };
    last_modified_at.is_some_and(|modified| modified > made_at)
        || costs_read_at.is_some_and(|read| read > made_at - COST_READ_SETTLES_IN)
}

/// A name the view does not hold yet (`freeGroupName`): the value's, then "(2)", "(3)"...
/// `taken` holds the view's names in lower case.
pub fn free_group_name(wanted: &str, taken: &BTreeSet<String>) -> String {
    let base = js::slice(js::trim(wanted), 90);
    let base = if base.is_empty() { "Untitled" } else { base };
    if !taken.contains(&base.to_lowercase()) {
        return base.to_string();
    }
    (2..1000)
        .map(|number| format!("{base} ({number})"))
        .find(|candidate| !taken.contains(&candidate.to_lowercase()))
        .unwrap_or_else(|| {
            let id = Uuid::new_v4().simple().to_string();
            format!("{base} ({})", js::slice(&id, 8))
        })
}

/// Why a view's groups could not be made.
#[derive(Debug, thiserror::Error)]
pub enum GroupsError {
    /// The costs could not be read.
    #[error("the costs could not be read: {0}")]
    Costs(#[from] AnalyticsApiError),
    /// The database could not be read or written.
    #[error("the database could not be read or written: {0}")]
    Database(#[from] sqlx::Error),
    /// A group could not be written.
    #[error("{0}")]
    Write(#[from] DbError),
    /// The groups made for some values could not be written.
    #[error("a group could not be made for {0}")]
    Groups(String),
}

/// What a run does about the groups that OneUptime made before and a person has deleted, or
/// given rules of their own, since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletedGroups {
    /// It makes none in their place.
    StayAway,
    /// It makes them again.
    AreMadeAgain,
}

/// A group a view is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WantedGroup {
    /// What it is made for: a tag's value, or a team's ID.
    key: String,
    /// What it is called, when the name is free.
    name: String,
    /// The team it is linked to.
    team_id: Option<String>,
}

/// A name or a tag's value as it compares with another, as rules compare values: whatever its
/// case.
fn compared(text: &str) -> String {
    text.trim().to_lowercase()
}

fn groups_table() -> Result<&'static PgTableDescriptor, DbError> {
    find_pg_table("CloudCostGroup")
        .ok_or_else(|| DbError::Database("CloudCostGroup missing from Schema-IR".to_string()))
}

/// Makes the groups of views, reading each tag's values once per project.
#[derive(Debug)]
pub struct GroupMaker<'a> {
    service: &'a PgService,
    pool: &'a PgPool,
    clickhouse: Option<&'a ClickHouseClient>,
    server: InteractionProps,
    now: DateTime<Utc>,
    tag_values: HashMap<(Uuid, String), Vec<String>>,
}

impl<'a> GroupMaker<'a> {
    /// Groups are written through `service`, with its hooks, as OneUptime; the costs read from
    /// ClickHouse.
    pub fn new(
        service: &'a PgService,
        pool: &'a PgPool,
        clickhouse: Option<&'a ClickHouseClient>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            service,
            pool,
            clickhouse,
            server: InteractionProps::root(),
            now,
            tag_values: HashMap::new(),
        }
    }

    /// Each value a tag carries in the costs kept, the costliest first (`readTagValues`). A
    /// read that fails is tried again by the next view that asks.
    async fn values_of(
        &mut self,
        project_id: Uuid,
        tag_key: &str,
    ) -> Result<Vec<String>, GroupsError> {
        let key = (project_id, tag_key.to_string());
        if let Some(values) = self.tag_values.get(&key) {
            return Ok(values.clone());
        }
        let client = self.clickhouse.ok_or_else(|| {
            AnalyticsApiError::Internal("this server has no ClickHouse".to_string())
        })?;
        let today = self.now.date_naive();
        let kept = CostWindow {
            start: today - Duration::days(CLOUD_COST_MAX_DAYS),
            last_day: today + Duration::days(1),
        };
        let reader = AllocationReader::new(client, self.pool, &self.server, project_id);
        // Every currency's costs: a value's order is by what its clouds billed.
        let from = reader.costs_from(kept, "USD", &[], "cost").await?;
        let values: Vec<String> = reader
            .cost_rows(&tag_values(&from, tag_key, MAX_GROUPS_PER_VIEW))
            .await?
            .iter()
            .map(|row| js::trim(&json_text(row.get("value"))).to_string())
            .filter(|value| !value.is_empty())
            .collect();
        self.tag_values.insert(key, values.clone());
        Ok(values)
    }

    /// The teams that own a cloud resource of the project, by name (`readOwnerTeams`).
    async fn owner_teams(&self, project_id: Uuid) -> Result<Vec<(String, String)>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT t."_id"::text AS "id", t."name" FROM "Team" t
               WHERE t."projectId" = $1 AND t."deletedAt" IS NULL
                 AND t."_id" IN (SELECT o."teamId" FROM "CloudResourceOwnerTeam" o
                                 WHERE o."projectId" = $1 AND o."deletedAt" IS NULL)"#,
        )
        .bind(project_id)
        .fetch_all(self.pool)
        .await?;
        let mut teams = Vec::with_capacity(rows.len());
        for row in rows {
            let id: String = row.try_get("id")?;
            let name: Option<String> = row.try_get("name")?;
            teams.push((id.to_lowercase(), name.unwrap_or_default()));
        }
        teams.sort_by(|a, b| locale_compare(&a.1, &b.1));
        Ok(teams)
    }

    /// The groups a view made per `made_per` is to have: of a tag's values the costliest first, of
    /// teams by name.
    async fn wanted_groups(
        &mut self,
        project_id: Uuid,
        made_per: &MadePer,
    ) -> Result<Vec<WantedGroup>, GroupsError> {
        Ok(match made_per {
            MadePer::TagValue(tag_key) => self
                .values_of(project_id, tag_key)
                .await?
                .into_iter()
                .map(|value| WantedGroup {
                    name: value.clone(),
                    key: value,
                    team_id: None,
                })
                .collect(),
            MadePer::OwnerTeam => self
                .owner_teams(project_id)
                .await?
                .into_iter()
                .map(|(id, name)| WantedGroup {
                    name: if name.is_empty() { id.clone() } else { name },
                    key: id.clone(),
                    team_id: Some(id),
                })
                .collect(),
        })
    }

    /// Makes the groups a view made per tag value or owner team is missing, and says how many
    /// it made (`makeGroupsForView`). Nothing for a view written by hand, or gone. In a view that
    /// was made per something else before, they come in the place of the groups made for that.
    pub async fn make_for_view(
        &mut self,
        view_id: Uuid,
        deleted: DeletedGroups,
    ) -> Result<usize, GroupsError> {
        let Some(view) = sqlx::query(
            r#"SELECT "projectId", "grouping", "tagKey", "groupsMadeFor" FROM "CloudCostView"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(view_id)
        .fetch_optional(self.pool)
        .await?
        else {
            return Ok(0);
        };
        let project_id: Uuid = view.try_get("projectId")?;
        let grouping: String = view.try_get("grouping")?;
        let tag_key: Option<String> = view.try_get("tagKey")?;
        let Some(made_per) = MadePer::of_view(Some(&grouping), tag_key.as_deref()) else {
            return Ok(0);
        };
        let mut made_so_far = MadeSoFar::read(view.try_get("groupsMadeFor")?, &made_per);

        let wanted = self.wanted_groups(project_id, &made_per).await?;
        // Read after the costs, which can take a while: the view's groups as they are now.
        let (replaced, kept): (Vec<GroupOfView>, Vec<GroupOfView>) =
            read_groups(self.pool, view_id, &made_per)
                .await?
                .into_iter()
                .partition(GroupOfView::is_replaced);
        let mut made_for: BTreeSet<String> = kept
            .iter()
            .filter_map(|group| match &group.standing {
                Standing::MadeFor(value) => Some(compared(value)),
                Standing::Written | Standing::LeftOver { .. } => None,
            })
            .collect();
        made_so_far.keys.extend(made_for.iter().cloned());
        if deleted == DeletedGroups::StayAway {
            made_for.extend(made_so_far.keys.iter().cloned());
        }
        let missing: Vec<WantedGroup> = wanted
            .into_iter()
            .filter(|group| made_for.insert(compared(&group.key)))
            .collect();
        let room = MAX_GROUPS_PER_VIEW.saturating_sub(kept.len());
        let first = self
            .make_room(&replaced, &kept, missing.len().min(room))
            .await?;
        self.take_away(&replaced).await?;

        let mut taken: BTreeSet<String> = kept.iter().map(|group| compared(&group.name)).collect();
        let mut made = 0;
        let mut refused: Vec<String> = Vec::new();
        for group in missing {
            if made >= room {
                break;
            }
            let name = free_group_name(&group.name, &taken);
            let order = first.map(|first| first + made as i64);
            match self
                .create(project_id, view_id, &name, order, &group, &made_per)
                .await
            {
                Ok(()) => {
                    taken.insert(name.to_lowercase());
                    made_so_far.keys.insert(compared(&group.key));
                    made += 1;
                }
                // The others are still made; the next run tries this one again.
                Err(error) => refused.push(format!("{}: {error}", group.key)),
            }
        }
        sqlx::query(
            r#"UPDATE "CloudCostView"
               SET "groupsMadeAt" = $2, "groupsMadeFor" = $3, "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(view_id)
        .bind(self.now)
        .bind(sqlx::types::Json(&made_so_far))
        .execute(self.pool)
        .await?;
        if refused.is_empty() {
            Ok(made)
        } else {
            Err(GroupsError::Groups(refused.join("; ")))
        }
    }

    /// Where the first of `count` new groups goes to come in the place of the `replaced` ones:
    /// where the first of those stands, with the groups `kept` behind it moved on as far as the
    /// new ones need. `None` when none is replaced: the new ones are added to the end of the list.
    async fn make_room(
        &self,
        replaced: &[GroupOfView],
        kept: &[GroupOfView],
        count: usize,
    ) -> Result<Option<i64>, sqlx::Error> {
        let Some(first) = replaced.first().map(|group| group.order) else {
            return Ok(None);
        };
        let behind: Vec<&GroupOfView> = kept.iter().filter(|group| group.order >= first).collect();
        let step = behind
            .first()
            .map_or(0, |next| first + count as i64 - next.order);
        if step > 0 {
            let ids: Vec<Uuid> = behind.iter().map(|group| group.id).collect();
            sqlx::query(
                r#"UPDATE "CloudCostGroup"
                   SET "order" = "order" + $2, "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(ids)
            .bind(step)
            .execute(self.pool)
            .await?;
        }
        Ok(Some(first))
    }

    /// Takes away groups OneUptime made. One that somebody changed since it was read stays.
    async fn take_away(&self, groups: &[GroupOfView]) -> Result<(), DbError> {
        if groups.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = groups.iter().map(|group| group.id.to_string()).collect();
        let query = Map::from_iter([
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            ),
            ("lastModifiedAt".to_string(), json!({ "_type": "IsNull" })),
        ]);
        self.service
            .delete_by(groups_table()?, DeleteBy::new(query, self.server.clone()))
            .await
            .map(|_| ())
    }

    /// Creates a group of the view, at `order` in its list or at the end of it.
    async fn create(
        &self,
        project_id: Uuid,
        view_id: Uuid,
        name: &str,
        order: Option<i64>,
        group: &WantedGroup,
        made_per: &MadePer,
    ) -> Result<(), DbError> {
        let mut data = Map::from_iter([
            ("projectId".to_string(), json!(project_id.to_string())),
            ("cloudCostViewId".to_string(), json!(view_id.to_string())),
            ("name".to_string(), json!(name)),
            ("automaticKey".to_string(), json!(group.key)),
            (
                "rules".to_string(),
                rules_json(&[made_per.rule_for(&group.key)]),
            ),
        ]);
        if let Some(order) = order {
            data.insert("order".to_string(), json!(order));
        }
        if let Some(team_id) = &group.team_id {
            data.insert("teamId".to_string(), json!(team_id));
        }
        self.service
            .create(groups_table()?, data, &self.server, Vec::new())
            .await
            .map(|_| ())
    }
}

/// A view made per tag value or owner team, as the hourly job passes over it or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeView {
    /// The view.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Whether its groups are made per value of a tag, and not per owner team.
    pub is_per_tag_value: bool,
    /// When its groups were last made.
    pub groups_made_at: Option<DateTime<Utc>>,
    /// When a person last changed it.
    pub last_modified_at: Option<DateTime<Utc>>,
}

/// Every view made per tag value or owner team.
pub async fn read_made_views(pool: &PgPool) -> Result<Vec<MadeView>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "grouping", "groupsMadeAt", "lastModifiedAt"
           FROM "CloudCostView"
           WHERE "grouping" IN ('TagValue', 'OwnerTeam') AND "deletedAt" IS NULL
           LIMIT 10000"#,
    )
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let grouping: String = row.try_get("grouping")?;
            Ok(MadeView {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                is_per_tag_value: grouping == "TagValue",
                groups_made_at: row.try_get("groupsMadeAt")?,
                last_modified_at: row.try_get("lastModifiedAt")?,
            })
        })
        .collect()
}

/// When each project's costs were last read (`readCostsReadAt`): the newest `readAt` of its
/// accounts' cost summaries, which a connection's read writes once it has kept its rows. A
/// project none of whose accounts has a summary is left out.
pub async fn read_costs_read_at(
    pool: &PgPool,
    project_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, DateTime<Utc>>, sqlx::Error> {
    let mut latest: BTreeMap<Uuid, DateTime<Utc>> = BTreeMap::new();
    if project_ids.is_empty() {
        return Ok(latest);
    }
    let rows = sqlx::query(
        r#"SELECT a."projectId", a."costSummary"->>'readAt' AS "readAt" FROM "CloudAccount" a
           WHERE a."projectId" = ANY($1) AND a."deletedAt" IS NULL
             AND a."costSummary" IS NOT NULL"#,
    )
    .bind(project_ids)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let project_id: Uuid = row.try_get("projectId")?;
        let read_at: Option<String> = row.try_get("readAt")?;
        let read_at = read_at.and_then(|text| DateTime::parse_from_rfc3339(&text).ok());
        if let Some(read_at) = read_at.map(|moment| moment.with_timezone(&Utc)) {
            latest
                .entry(project_id)
                .and_modify(|known| *known = read_at.max(*known))
                .or_insert(read_at);
        }
    }
    Ok(latest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_view_is_read_again_after_a_change_or_a_read_of_its_costs() {
        let made = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let minutes = |count: i64| Some(made + Duration::minutes(count));
        assert!(is_tag_view_due(None, None, None));
        assert!(!is_tag_view_due(Some(made), None, None));
        assert!(!is_tag_view_due(Some(made), minutes(-5), minutes(-31)));
        assert!(is_tag_view_due(Some(made), minutes(1), None));
        // A read that began just before may still have been writing its rows.
        assert!(is_tag_view_due(Some(made), None, minutes(-29)));
        assert!(is_tag_view_due(Some(made), None, minutes(60)));
    }

    #[test]
    fn a_group_is_given_a_name_its_view_does_not_hold() {
        let taken: BTreeSet<String> = ["payments", "payments (2)"]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(free_group_name(" Payments ", &taken), "Payments (3)");
        assert_eq!(free_group_name("Core", &taken), "Core");
        assert_eq!(free_group_name("  ", &taken), "Untitled");
        assert_eq!(free_group_name(&"x".repeat(200), &taken).len(), 90);
    }
}

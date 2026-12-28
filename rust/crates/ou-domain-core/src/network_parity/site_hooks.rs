//! The tree of network sites: where a site may be put, its path and its depth, and the rollups
//! that a move or another rollup rule asks for (Node's `NetworkSiteService` hooks).
//!
//! The project's site types say which levels are above which. They do not pin a site to one
//! place: a parent is optional, may skip levels, and may be of an unrelated type. What is
//! refused is a parent whose type is below the site's own, and one of a unit-level type, whose
//! sites hold devices and no sites.

use super::hooks::{json_uuid_field, writes};
use super::*;

/// How many levels a tree has at most: a path of more ids does not fit its column.
const MAX_LEVELS: i32 = MAX_NETWORK_SITE_DEPTH + 1;

/// What a site's status is worked out by besides its devices.
const ROLLUP_RULE_COLUMNS: [&str; 2] = ["healthRollupPolicy", "offlineThresholdPercent"];

fn refused(why: impl Into<String>) -> DbError {
    DbError::BadData(why.into())
}

fn unread(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// The levels of a site's path: the site's own and those above it.
fn levels(path: &str) -> i32 {
    let ids = path.split('/').filter(|id| !id.is_empty()).count();
    i32::try_from(ids).unwrap_or(i32::MAX)
}

/// A site type, as the rules read it.
#[derive(Debug, Clone)]
struct SiteType {
    project_id: Uuid,
    name: String,
    is_unit_level: bool,
    parent_id: Option<Uuid>,
}

#[derive(Debug, Default)]
struct SiteTypes(HashMap<Uuid, SiteType>);

impl SiteTypes {
    /// The types of these projects, and `named`, whatever project it is of.
    async fn read(pool: &PgPool, projects: &[Uuid], named: Option<Uuid>) -> Result<Self, DbError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "isUnitLevel", "parentNetworkSiteTypeId"
               FROM "NetworkSiteType"
               WHERE "deletedAt" IS NULL AND ("projectId" = ANY($1) OR "_id" = $2)"#,
        )
        .bind(projects)
        .bind(named)
        .fetch_all(pool)
        .await
        .map_err(unread)?;
        let mut types = HashMap::new();
        for row in rows {
            let site_type = SiteType {
                project_id: row.try_get("projectId").map_err(unread)?,
                name: row.try_get("name").map_err(unread)?,
                is_unit_level: row.try_get("isUnitLevel").map_err(unread)?,
                parent_id: row.try_get("parentNetworkSiteTypeId").map_err(unread)?,
            };
            types.insert(row.try_get("_id").map_err(unread)?, site_type);
        }
        Ok(Self(types))
    }

    /// Refuses a site of `project` that is of `site_type` where it may not be
    /// (`validateSiteTypeEdge`). `parent` is the type of the site above it, if there is one.
    fn check(
        &self,
        project: Uuid,
        site_type: Option<Uuid>,
        parent: Option<Option<Uuid>>,
    ) -> Result<(), DbError> {
        let Some(own_id) = site_type else {
            return match parent {
                Some(_) => Err(refused(
                    "A network site with a parent must have a network site type.",
                )),
                None => Ok(()),
            };
        };
        let own = self.0.get(&own_id);
        let own = own.ok_or_else(|| refused("Network site type not found."))?;
        if own.project_id != project {
            return Err(refused(
                "Network site type must belong to the same project.",
            ));
        }
        // A parent from before there were types is at no level that could be wrong.
        let Some(parent_id) = parent.flatten() else {
            return Ok(());
        };
        let Some(above) = self.0.get(&parent_id) else {
            return Ok(());
        };
        if above.is_unit_level {
            return Err(refused(format!(
                "Sites of network site type \"{}\" are unit level, so they cannot have child sites.",
                above.name
            )));
        }
        if parent_id == own_id {
            return Ok(());
        }
        // Up from the parent's type: the site's own type there means that the parent is below it.
        let mut seen = HashSet::from([parent_id]);
        let mut next = above.parent_id;
        while let Some(id) = next.filter(|id| seen.insert(*id)) {
            if id == own_id {
                let (own, above) = (&own.name, &above.name);
                return Err(refused(format!(
                    "A site of network site type \"{own}\" cannot be placed under a site of network site type \"{above}\", because \"{above}\" sits below \"{own}\" in the site type hierarchy."
                )));
            }
            next = self.0.get(&id).and_then(|above| above.parent_id);
        }
        Ok(())
    }
}

/// The site that another is put under.
struct ParentSite {
    id: Uuid,
    project_id: Uuid,
    site_type: Option<Uuid>,
    path: String,
}

impl ParentSite {
    async fn read(pool: &PgPool, id: Uuid) -> Result<Self, DbError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "networkSiteTypeId", "materializedPath"
               FROM "NetworkSite" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(unread)?
        .ok_or_else(|| refused("Parent site not found."))?;
        let path: Option<String> = row.try_get("materializedPath").map_err(unread)?;
        Ok(Self {
            id,
            project_id: row.try_get("projectId").map_err(unread)?,
            site_type: row.try_get("networkSiteTypeId").map_err(unread)?,
            path: path.unwrap_or_else(|| format_site_materialized_path(None, id)),
        })
    }

    /// Refuses the site `id` of `project`, which with what is below it is `height` levels high,
    /// where it cannot be: under itself, in another project's tree or too deep.
    fn check(&self, id: Uuid, project: Uuid, height: i32) -> Result<(), DbError> {
        if self.id == id {
            return Err(refused("A site cannot be its own parent."));
        }
        if self.project_id != project {
            return Err(refused("Parent site must belong to the same project."));
        }
        if levels(&self.path) + height > MAX_LEVELS {
            return Err(refused(format!(
                "A network site hierarchy can be at most {MAX_LEVELS} levels deep, and this placement would make it deeper. Move the sites below it first, or attach this one higher up."
            )));
        }
        Ok(())
    }

    /// Whether this site is the site `id` or is below it.
    async fn is_at_or_below(&self, pool: &PgPool, id: Uuid) -> Result<bool, DbError> {
        let id_text = id.to_string();
        let is_on_path = |level: &str| level.eq_ignore_ascii_case(&id_text);
        if self.path.split('/').any(is_on_path) {
            return Ok(true);
        }
        is_site_descendant_via_parent_walk(pool, self.id, id).await
    }
}

/// A site as it was before an update.
#[derive(Debug, Clone)]
struct SiteBefore {
    id: Uuid,
    project_id: Uuid,
    parent_id: Option<Uuid>,
    site_type: Option<Uuid>,
    path: Option<String>,
}

impl SiteBefore {
    fn of_row(row: &PgRow) -> Option<Self> {
        let path = row.get("materializedPath").and_then(Value::as_str);
        Some(Self {
            id: json_uuid_field(row, "_id")?,
            project_id: json_uuid_field(row, "projectId")?,
            parent_id: json_uuid_field(row, "parentSiteId"),
            site_type: json_uuid_field(row, "networkSiteTypeId"),
            path: path.map(str::to_string),
        })
    }

    /// The levels of the site and what is below it (`getSubtreeHeight`).
    async fn height(&self, pool: &PgPool) -> Result<i32, DbError> {
        let Some(path) = &self.path else {
            return Ok(1);
        };
        let deepest: Option<i32> = sqlx::query_scalar(
            r#"SELECT MAX("depth") FROM "NetworkSite"
               WHERE "projectId" = $1 AND "materializedPath" LIKE $2 || '%'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(path)
        .fetch_one(pool)
        .await
        .map_err(unread)?;
        let own_depth = levels(path) - 1;
        Ok(deepest.map_or(1, |deepest| (deepest - own_depth + 1).max(1)))
    }
}

/// A site that an update puts elsewhere.
struct SiteMove {
    site: SiteBefore,
    path: String,
}

impl SiteMove {
    /// Writes the paths of the sites below the moved one, and its own.
    async fn write(&self, pool: &PgPool) -> Result<(), DbError> {
        let before = self.site.path.as_deref();
        let deeper = levels(&self.path) - before.map_or(1, levels);
        if let Some(before) = before.filter(|before| *before != self.path) {
            sqlx::query(
                r#"UPDATE "NetworkSite"
                   SET "materializedPath" = $3 || substring("materializedPath" FROM length($2) + 1),
                       "depth" = COALESCE("depth", 0) + $4, "updatedAt" = now()
                   WHERE "projectId" = $1 AND "_id" <> $5 AND "materializedPath" LIKE $2 || '%'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(self.site.project_id)
            .bind(before)
            .bind(&self.path)
            .bind(deeper)
            .bind(self.site.id)
            .execute(pool)
            .await
            .map_err(unread)?;
        }
        sqlx::query(
            r#"UPDATE "NetworkSite" SET "materializedPath" = $2, "depth" = $3
               WHERE "_id" = $1
                 AND ("materializedPath", "depth") IS DISTINCT FROM ($2::varchar, $3::int4)"#,
        )
        .bind(self.site.id)
        .bind(&self.path)
        .bind(levels(&self.path) - 1)
        .execute(pool)
        .await
        .map_err(unread)?;
        Ok(())
    }
}

#[derive(Default)]
struct SiteUpdateCarry {
    /// Held until the sites below those that move have their new places too.
    turn: SiteTreeTurn,
    moves: Vec<SiteMove>,
    /// The sites whose rollup rule is written, each with its project.
    ruled_anew: Vec<(Uuid, Option<Uuid>)>,
}

/// `ModelHooks` for `"NetworkSite"`: its place in the tree, which one write at a time changes
/// (`SiteTreeTurn`), and its rollup after a change.
#[derive(Debug, Default)]
pub struct NetworkSiteHooks;

/// Refuses an update that leaves one of `sites` where its type may not be, or a site below one
/// of them where that site's type may not be.
async fn check_types(
    pool: &PgPool,
    sites: &[SiteBefore],
    data: &PgRow,
    parent: Option<&ParentSite>,
) -> Result<(), DbError> {
    let is_moved = data.contains_key("parentSiteId");
    let written = json_uuid_field(data, "networkSiteTypeId");
    let is_typed_anew = data.contains_key("networkSiteTypeId");
    let projects: Vec<Uuid> = sites.iter().map(|site| site.project_id).collect();
    let types = SiteTypes::read(pool, &projects, written).await?;
    let parents: Vec<Uuid> = sites.iter().filter_map(|site| site.parent_id).collect();
    let type_of_parent: HashMap<Uuid, Option<Uuid>> = if is_moved {
        HashMap::new()
    } else {
        let sql = r#"SELECT "_id", "networkSiteTypeId" FROM "NetworkSite"
                     WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#;
        let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(sql)
            .bind(&parents)
            .fetch_all(pool)
            .await
            .map_err(unread)?;
        rows.into_iter().collect()
    };
    for site in sites {
        let site_type = if is_typed_anew {
            written
        } else {
            site.site_type
        };
        let parent_type = if is_moved {
            parent.map(|parent| parent.site_type)
        } else {
            let parent_id = site.parent_id;
            parent_id.map(|id| type_of_parent.get(&id).copied().flatten())
        };
        types.check(site.project_id, site_type, parent_type)?;
        if site_type == site.site_type {
            continue;
        }
        let below: Vec<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT DISTINCT "networkSiteTypeId" FROM "NetworkSite"
               WHERE "projectId" = $1 AND "parentSiteId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(site.project_id)
        .bind(site.id)
        .fetch_all(pool)
        .await
        .map_err(unread)?;
        if site_type.is_none() && !below.is_empty() {
            return Err(refused(
                "A network site with child sites must have a network site type.",
            ));
        }
        for child_type in below {
            types.check(site.project_id, child_type, Some(site_type))?;
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for NetworkSiteHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let turn = SiteTreeTurn::of_create(ctx, &create_by).await?;
        let id = json_uuid_field(&create_by.data, "_id").unwrap_or_else(Uuid::new_v4);
        let site_type = json_uuid_field(&create_by.data, "networkSiteTypeId");
        let parent_id = json_uuid_field(&create_by.data, "parentSiteId");
        let mut parent = None;
        if let Some(pool) = ctx.service.primary_pool() {
            if let Some(parent_id) = parent_id {
                parent = Some(ParentSite::read(pool, parent_id).await?);
            }
            let project = json_uuid_field(&create_by.data, "projectId")
                .or_else(|| parent.as_ref().map(|parent| parent.project_id));
            if let Some(project) = project {
                if let Some(parent) = &parent {
                    parent.check(id, project, 1)?;
                }
                let types = SiteTypes::read(pool, &[project], site_type).await?;
                let parent_type = parent.as_ref().map(|parent| parent.site_type);
                types.check(project, site_type, parent_type)?;
            }
        }
        let above = parent.as_ref().map(|parent| parent.path.as_str());
        let path = format_site_materialized_path(above, id);
        let data = &mut create_by.data;
        data.insert("_id".to_string(), json!(id.to_string()));
        data.insert("depth".to_string(), json!(levels(&path) - 1));
        data.insert("materializedPath".to_string(), json!(path));
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(turn),
        ))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        SiteTreeTurn::end_carried(&mut on_create.carry_forward).await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Where the site stands in the tree follows from its parents, whoever asks for another
        // place: the sites below it are found by it.
        if writes(&update_by, &["materializedPath", "depth"]) {
            return Err(refused(
                "materializedPath and depth are managed by the Network Site hierarchy and cannot be updated directly.",
            ));
        }
        let is_moved = writes(&update_by, &["parentSiteId"]);
        let is_typed_anew = writes(&update_by, &["networkSiteTypeId"]);
        let is_ruled_anew = writes(&update_by, &ROLLUP_RULE_COLUMNS);
        if !is_moved && !is_typed_anew && !is_ruled_anew {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let turn = if is_moved || is_typed_anew {
            SiteTreeTurn::of_update(ctx, &mut update_by).await?
        } else {
            SiteTreeTurn::default()
        };
        let select = [
            "_id",
            "projectId",
            "parentSiteId",
            "networkSiteTypeId",
            "materializedPath",
        ]
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let sites: Vec<SiteBefore> = rows.iter().filter_map(SiteBefore::of_row).collect();
        let mut carry = SiteUpdateCarry {
            turn,
            ..SiteUpdateCarry::default()
        };
        if is_ruled_anew {
            carry.ruled_anew = sites
                .iter()
                .map(|site| (site.project_id, Some(site.id)))
                .collect();
        }

        let parent = match json_uuid_field(&update_by.data, "parentSiteId") {
            Some(parent_id) => Some(ParentSite::read(pool, parent_id).await?),
            None => None,
        };
        if is_moved {
            for site in &sites {
                if let Some(parent) = &parent {
                    parent.check(site.id, site.project_id, site.height(pool).await?)?;
                    if parent.is_at_or_below(pool, site.id).await? {
                        return Err(refused(
                            "Cannot move a site under itself or one of its own descendants.",
                        ));
                    }
                }
                let above = parent.as_ref().map(|parent| parent.path.as_str());
                carry.moves.push(SiteMove {
                    path: format_site_materialized_path(above, site.id),
                    site: site.clone(),
                });
            }
        }
        if is_moved || is_typed_anew {
            check_types(pool, &sites, &update_by.data, parent.as_ref()).await?;
        }
        if let [moved] = carry.moves.as_slice() {
            // With the move itself, so that no reader sees one without the other.
            let columns = &mut update_by.server_set_columns;
            columns.insert("materializedPath".to_string(), json!(moved.path));
            columns.insert("depth".to_string(), json!(levels(&moved.path) - 1));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(mut carry) = on_update.carry_forward.take::<SiteUpdateCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let updated: HashSet<&Uuid> = updated_ids.iter().collect();
        carry.moves.retain(|moved| updated.contains(&moved.site.id));
        // The deepest first: a site that moves out from under another that moves too is no
        // longer below it when that one's turn comes.
        carry.moves.sort_by_key(|moved| {
            let before = moved.site.path.as_deref();
            std::cmp::Reverse(before.map_or(0, levels))
        });
        let mut to_roll_up = carry.ruled_anew;
        to_roll_up.retain(|(_, site)| site.is_some_and(|site| updated.contains(&site)));
        for moved in &carry.moves {
            moved.write(pool).await?;
            let site = &moved.site;
            to_roll_up.push((site.project_id, Some(site.id)));
            to_roll_up.push((site.project_id, site.parent_id));
        }
        carry.turn.end().await;
        roll_up_sites(pool, to_roll_up).await;
        Ok(())
    }
}

async fn is_site_descendant_via_parent_walk(
    pool: &PgPool,
    candidate: Uuid,
    ancestor: Uuid,
) -> Result<bool, DbError> {
    let mut cur = Some(candidate);
    for _ in 0..=(MAX_NETWORK_SITE_DEPTH + 4) {
        let Some(id) = cur else {
            return Ok(false);
        };
        if id == ancestor {
            return Ok(true);
        }
        cur = sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "parentSiteId" FROM "NetworkSite" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?
        .flatten();
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT: Uuid = Uuid::from_u128(1);
    const REGION: Uuid = Uuid::from_u128(10);
    const MARKET: Uuid = Uuid::from_u128(11);
    const UNIT: Uuid = Uuid::from_u128(12);
    const DATA_CENTER: Uuid = Uuid::from_u128(13);
    const OF_ANOTHER_PROJECT: Uuid = Uuid::from_u128(14);

    /// Region, below it Market, below it Unit, whose sites hold devices; and Data Center.
    fn types() -> SiteTypes {
        let site_type = |name: &str, parent_id, is_unit_level| SiteType {
            project_id: PROJECT,
            name: name.to_string(),
            is_unit_level,
            parent_id,
        };
        SiteTypes(HashMap::from([
            (REGION, site_type("Region", None, false)),
            (MARKET, site_type("Market", Some(REGION), false)),
            (UNIT, site_type("Unit", Some(MARKET), true)),
            (DATA_CENTER, site_type("Data Center", None, false)),
            (
                OF_ANOTHER_PROJECT,
                SiteType {
                    project_id: Uuid::from_u128(2),
                    ..site_type("Region", None, false)
                },
            ),
        ]))
    }

    fn why(result: Result<(), DbError>) -> Option<String> {
        match result {
            Err(DbError::BadData(why)) => Some(why),
            Err(other) => Some(format!("{other:?}")),
            Ok(()) => None,
        }
    }

    #[test]
    fn only_a_parent_below_the_sites_own_type_is_refused() {
        let types = types();
        let check = |own, parent| why(types.check(PROJECT, own, parent));
        for (own, parent) in [
            (None, None),
            (Some(UNIT), None),
            (Some(UNIT), Some(Some(MARKET))),
            (Some(UNIT), Some(Some(REGION))),
            (Some(UNIT), Some(Some(DATA_CENTER))),
            (Some(REGION), Some(Some(REGION))),
            (Some(REGION), Some(Some(DATA_CENTER))),
            (Some(MARKET), Some(None)),
            (Some(MARKET), Some(Some(Uuid::from_u128(99)))),
        ] {
            assert_eq!(check(own, parent), None, "{own:?} under {parent:?}");
        }
        for (own, parent, words) in [
            (
                None,
                Some(Some(REGION)),
                "A network site with a parent must have a network site type.",
            ),
            (
                Some(REGION),
                Some(Some(MARKET)),
                "A site of network site type \"Region\" cannot be placed under a site of network site type \"Market\", because \"Market\" sits below \"Region\" in the site type hierarchy.",
            ),
            (
                Some(UNIT),
                Some(Some(UNIT)),
                "Sites of network site type \"Unit\" are unit level, so they cannot have child sites.",
            ),
            (
                Some(Uuid::from_u128(99)),
                None,
                "Network site type not found.",
            ),
            (
                Some(OF_ANOTHER_PROJECT),
                None,
                "Network site type must belong to the same project.",
            ),
        ] {
            assert_eq!(check(own, parent).as_deref(), Some(words));
        }
    }

    #[test]
    fn types_that_are_above_each_other_end_the_search() -> TestResult {
        let mut types = types();
        types.0.get_mut(&REGION).ok_or("no region")?.parent_id = Some(MARKET);
        assert_eq!(
            why(types.check(PROJECT, Some(DATA_CENTER), Some(Some(REGION)))),
            None
        );
        Ok(())
    }

    /// Regression for #21808 (Site 1): `is_site_descendant_via_parent_walk` returns `Err` when the
    /// database read fails instead of answering `false`.
    #[tokio::test]
    async fn is_site_descendant_via_parent_walk_returns_err_on_db_failure() -> TestResult {
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let res =
            is_site_descendant_via_parent_walk(&dead_pool, Uuid::new_v4(), Uuid::new_v4()).await;
        assert!(matches!(res, Err(DbError::Database(_))), "{res:?}");
        Ok(())
    }
}

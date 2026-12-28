//! `NetworkSiteType` create and update hierarchy validation (`NetworkSiteTypeService`,
//! `#16558`):
//! - validates parent existence, project membership, non-self-parent, and non-unit-level parent;
//! - detects cycles (`cannot be moved under one of its descendants`);
//! - prevents retroactive concrete `NetworkSite` tree inversion when re-parenting a site type;
//! - prevents marking a site type `isUnitLevel = true` while it has child types or sites with
//!   child sites;
//! - assigns next sibling `order` on create when omitted.
//!
//! What is checked against the types and sites as they stand waits for its turn
//! ([`SiteTreeTurn`]), which the hooks after the write end.

use super::*;
use crate::network_parity::SiteTreeTurn;
use ou_wire::LIMIT_MAX;

const PARENT_TYPE_KEYS: &[&str] = &["parentNetworkSiteTypeId", "parentNetworkSiteType"];
const PROJECT_KEYS: &[&str] = &["projectId", "project"];
const EXISTING_SITES_WOULD_INVERT_MESSAGE: &str = "This site type's parent cannot be changed because an existing site is already placed under a site that the move would push below it. Move that site first, then change the type.";

fn same_id(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn norm_id(id: &str) -> String {
    id.trim().to_ascii_lowercase()
}

fn read_validated_relation_id(
    data: &PgRow,
    keys: &[&str],
    title: &str,
    invalid_label: &str,
) -> Result<Option<String>, DbError> {
    for key in keys {
        let Some(val) = data.get(*key) else {
            continue;
        };
        let is_clear = val.is_null() || val.as_str().is_some_and(str::is_empty);
        if !is_clear {
            let parsed = relation_id::read(val).filter(|id| Uuid::parse_str(id.trim()).is_ok());
            if parsed.is_none() {
                return Err(DbError::BadData(format!(
                    "{key} must contain a valid {invalid_label} ID."
                )));
            }
        }
    }
    relation_id::read_consistent(data, keys, title)
}

async fn find_all_rows(
    service: &PgService,
    table_name: &str,
    query: Map<String, Value>,
    select: Map<String, Value>,
) -> Result<Vec<PgRow>, DbError> {
    let Some(table) = find_table(table_name) else {
        return Ok(Vec::new());
    };
    let mut rows = Vec::new();
    let mut skip: u64 = 0;
    let sort = Map::from_iter([("_id".to_string(), json!(1))]);
    let root = InteractionProps::root_no_hooks();
    loop {
        let page = service
            .find_by(
                table,
                query.clone(),
                Some(&select),
                Some(&sort),
                skip,
                LIMIT_MAX,
                &root,
                false,
            )
            .await?
            .rows;
        let len = page.len() as u32;
        rows.extend(page);
        if len < LIMIT_MAX {
            return Ok(rows);
        }
        skip = skip.saturating_add(u64::from(len));
    }
}

fn descendant_ids(root_id: &str, all_types: &[PgRow]) -> HashSet<String> {
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for row in all_types {
        if let (Some(id), Some(parent_id)) = (
            row.get("_id").and_then(relation_id::read),
            row.get("parentNetworkSiteTypeId")
                .and_then(relation_id::read),
        ) {
            children_by_parent
                .entry(norm_id(&parent_id))
                .or_default()
                .push(norm_id(&id));
        }
    }
    let mut visited = HashSet::new();
    let mut stack = vec![norm_id(root_id)];
    while let Some(current) = stack.pop() {
        if let Some(children) = children_by_parent.get(&current) {
            for child in children {
                if visited.insert(child.clone()) {
                    stack.push(child.clone());
                }
            }
        }
    }
    visited
}

fn ancestor_chain(start_id: Option<&str>, all_types: &[PgRow]) -> HashSet<String> {
    let mut parent_by_id: HashMap<String, Option<String>> = HashMap::new();
    for row in all_types {
        if let Some(id) = row.get("_id").and_then(relation_id::read) {
            let parent = row
                .get("parentNetworkSiteTypeId")
                .and_then(relation_id::read)
                .map(|p| norm_id(&p));
            parent_by_id.insert(norm_id(&id), parent);
        }
    }
    let mut chain = HashSet::new();
    let mut cursor = start_id.map(norm_id);
    while let Some(curr) = cursor {
        if !chain.insert(curr.clone()) {
            break;
        }
        cursor = parent_by_id.get(&curr).cloned().flatten();
    }
    chain
}

async fn assert_parent_is_valid(
    ctx: HookContext<'_>,
    site_type_id: Option<&str>,
    parent_id: &str,
    project_id: &str,
    cached_types: Option<&[PgRow]>,
) -> Result<(), DbError> {
    if site_type_id.is_some_and(|id| same_id(id, parent_id)) {
        return Err(DbError::BadData(
            "A Network Site Type cannot be its own parent.".to_string(),
        ));
    }

    let Ok(parent_uuid) = Uuid::parse_str(parent_id.trim()) else {
        return Err(DbError::BadData(
            "Parent Network Site Type not found.".to_string(),
        ));
    };

    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
        ("isUnitLevel".to_string(), Value::Bool(true)),
    ]);
    let parent = ctx
        .service
        .find_one_by_id(
            ctx.table,
            parent_uuid,
            Some(&select),
            &InteractionProps::root_no_hooks(),
        )
        .await?;

    let Some(parent) = parent else {
        return Err(DbError::BadData(
            "Parent Network Site Type not found.".to_string(),
        ));
    };

    let parent_project = parent.get("projectId").and_then(relation_id::read);
    if !parent_project
        .as_deref()
        .is_some_and(|pid| same_id(pid, project_id))
    {
        return Err(DbError::BadData(
            "Parent Network Site Type not found.".to_string(),
        ));
    }

    if parent.get("isUnitLevel").and_then(Value::as_bool) == Some(true) {
        return Err(DbError::BadData(
            "A unit-level Network Site Type cannot have child types.".to_string(),
        ));
    }

    let Some(moving_id) = site_type_id else {
        return Ok(());
    };

    let owned_types;
    let all_types = match cached_types {
        Some(slice) => slice,
        None => {
            owned_types = find_all_rows(
                ctx.service,
                "NetworkSiteType",
                Map::from_iter([(
                    "projectId".to_string(),
                    Value::String(project_id.to_string()),
                )]),
                Map::from_iter([
                    ("_id".to_string(), Value::Bool(true)),
                    ("parentNetworkSiteTypeId".to_string(), Value::Bool(true)),
                ]),
            )
            .await?;
            &owned_types
        }
    };

    if descendant_ids(moving_id, all_types).contains(&norm_id(parent_id)) {
        return Err(DbError::BadData(
            "A Network Site Type cannot be moved under one of its descendants.".to_string(),
        ));
    }

    Ok(())
}

async fn assert_existing_sites_would_not_invert(
    service: &PgService,
    site_type_id: &str,
    project_id: &str,
    current_parent_id: Option<&str>,
    proposed_parent_id: Option<&str>,
    all_types: &[PgRow],
) -> Result<(), DbError> {
    let Some(proposed_parent_id) = proposed_parent_id else {
        return Ok(());
    };

    let old_chain = ancestor_chain(current_parent_id, all_types);
    let new_ancestors: Vec<String> = ancestor_chain(Some(proposed_parent_id), all_types)
        .into_iter()
        .filter(|id| !old_chain.contains(id))
        .collect();
    if new_ancestors.is_empty() {
        return Ok(());
    }

    let mut moved_subtree = descendant_ids(site_type_id, all_types);
    moved_subtree.insert(norm_id(site_type_id));

    if let Some(pool) = service.primary_pool() {
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(());
        };
        let new_ancestor_uuids: Vec<Uuid> = new_ancestors
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let moved_subtree_uuids: Vec<Uuid> = moved_subtree
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if new_ancestor_uuids.is_empty() || moved_subtree_uuids.is_empty() {
            return Ok(());
        }

        let inverted: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1
                 FROM "NetworkSite" child
                 INNER JOIN "NetworkSite" parent
                   ON parent."_id" = child."parentSiteId"
                  AND parent."deletedAt" IS NULL
                 WHERE child."projectId" = $1
                   AND child."deletedAt" IS NULL
                   AND child."networkSiteTypeId" = ANY($2::uuid[])
                   AND parent."projectId" = $1
                   AND parent."networkSiteTypeId" = ANY($3::uuid[])
               )"#,
        )
        .bind(project_uuid)
        .bind(&new_ancestor_uuids)
        .bind(&moved_subtree_uuids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        if inverted {
            return Err(DbError::BadData(
                EXISTING_SITES_WOULD_INVERT_MESSAGE.to_string(),
            ));
        }
        return Ok(());
    }

    // Fallback over PgService without direct pool access.
    let all_sites = find_all_rows(
        service,
        "NetworkSite",
        Map::from_iter([(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        )]),
        Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("parentSiteId".to_string(), Value::Bool(true)),
            ("networkSiteTypeId".to_string(), Value::Bool(true)),
        ]),
    )
    .await?;

    let new_ancestor_set: HashSet<String> = new_ancestors.into_iter().collect();
    let type_by_site_id: HashMap<String, String> = all_sites
        .iter()
        .filter_map(|row| {
            let sid = row.get("_id").and_then(relation_id::read)?;
            let tid = row.get("networkSiteTypeId").and_then(relation_id::read)?;
            Some((norm_id(&sid), norm_id(&tid)))
        })
        .collect();

    for site in &all_sites {
        let Some(child_type) = site.get("networkSiteTypeId").and_then(relation_id::read) else {
            continue;
        };
        if !new_ancestor_set.contains(&norm_id(&child_type)) {
            continue;
        }
        let Some(parent_site_id) = site.get("parentSiteId").and_then(relation_id::read) else {
            continue;
        };
        if type_by_site_id
            .get(&norm_id(&parent_site_id))
            .is_some_and(|parent_type| moved_subtree.contains(parent_type))
        {
            return Err(DbError::BadData(
                EXISTING_SITES_WOULD_INVERT_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

async fn assert_types_can_become_unit_level(
    service: &PgService,
    types_to_become_unit: &[&PgRow],
) -> Result<(), DbError> {
    let type_ids: Vec<Uuid> = types_to_become_unit
        .iter()
        .filter_map(|r| r.get("_id").and_then(relation_id::read))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    if type_ids.is_empty() {
        return Ok(());
    }

    if let Some(pool) = service.primary_pool() {
        let has_child_type: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "NetworkSiteType"
                 WHERE "parentNetworkSiteTypeId" = ANY($1::uuid[])
                   AND "deletedAt" IS NULL
               )"#,
        )
        .bind(&type_ids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        if has_child_type {
            return Err(DbError::BadData(
                "A Network Site Type with child types cannot be made unit-level.".to_string(),
            ));
        }

        let has_site_with_child: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1
                 FROM "NetworkSite" parent
                 INNER JOIN "NetworkSite" child
                   ON child."parentSiteId" = parent."_id"
                  AND child."deletedAt" IS NULL
                 WHERE parent."networkSiteTypeId" = ANY($1::uuid[])
                   AND parent."deletedAt" IS NULL
               )"#,
        )
        .bind(&type_ids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        if has_site_with_child {
            return Err(DbError::BadData(
                "A Network Site Type whose sites have child sites cannot be made unit-level."
                    .to_string(),
            ));
        }
        return Ok(());
    }

    Ok(())
}

async fn next_sibling_order(
    service: &PgService,
    project_id: &str,
    parent_id: Option<&str>,
) -> Result<i64, DbError> {
    if let Some(pool) = service.primary_pool() {
        if let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) {
            let max_order: Option<i64> =
                match parent_id.and_then(|p| Uuid::parse_str(p.trim()).ok()) {
                    Some(parent_uuid) => sqlx::query_scalar(
                        r#"SELECT MAX("order")::bigint FROM "NetworkSiteType"
                       WHERE "projectId" = $1
                         AND "parentNetworkSiteTypeId" = $2
                         AND "deletedAt" IS NULL"#,
                    )
                    .bind(project_uuid)
                    .bind(parent_uuid)
                    .fetch_one(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?,
                    None => sqlx::query_scalar(
                        r#"SELECT MAX("order")::bigint FROM "NetworkSiteType"
                       WHERE "projectId" = $1
                         AND "parentNetworkSiteTypeId" IS NULL
                         AND "deletedAt" IS NULL"#,
                    )
                    .bind(project_uuid)
                    .fetch_one(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?,
                };
            return Ok(max_order.map_or(1, |m| m + 1));
        }
    }
    Ok(1)
}

/// Validates hierarchy & assigns default sibling order on `NetworkSiteType` create.
pub(super) async fn on_before_create(
    ctx: HookContext<'_>,
    mut create_by: CreateBy,
) -> Result<OnCreate, DbError> {
    let parent_id = read_validated_relation_id(
        &create_by.data,
        PARENT_TYPE_KEYS,
        "parent Network Site Type",
        "Network Site Type",
    )?;
    let project_id = create_by
        .props
        .normalized_tenant_id()
        .or(read_validated_relation_id(
            &create_by.data,
            PROJECT_KEYS,
            "project",
            "Project",
        )?)
        .ok_or_else(|| DbError::BadData("Project ID is required.".to_string()))?;

    let turn = SiteTreeTurn::of_create(ctx, &create_by).await?;
    let self_id = create_by.data.get("_id").and_then(relation_id::read);
    if let Some(ref parent_id) = parent_id {
        assert_parent_is_valid(ctx, self_id.as_deref(), parent_id, &project_id, None).await?;
    }

    if create_by.data.get("order").is_none_or(Value::is_null) {
        let order = next_sibling_order(ctx.service, &project_id, parent_id.as_deref()).await?;
        create_by
            .data
            .insert("order".to_string(), Value::Number(order.into()));
    }

    Ok(OnCreate::with_carry_forward(
        create_by,
        CarryForward::new(turn),
    ))
}

/// Validates hierarchy cycles, site-tree inversion, `isUnitLevel`, and project immutability on
/// `NetworkSiteType` update.
pub(super) async fn on_before_update(
    ctx: HookContext<'_>,
    mut update_by: UpdateBy,
) -> Result<OnUpdate, DbError> {
    let is_parent_written = relation_id::is_present(&update_by.data, PARENT_TYPE_KEYS);
    let is_becoming_unit_level =
        update_by.data.get("isUnitLevel").and_then(Value::as_bool) == Some(true);
    let is_project_written = relation_id::is_present(&update_by.data, PROJECT_KEYS);

    if !is_parent_written && !is_becoming_unit_level && !is_project_written {
        return Ok(OnUpdate::new(update_by));
    }

    let proposed_project_id = if is_project_written {
        read_validated_relation_id(&update_by.data, PROJECT_KEYS, "project", "Project")?
    } else {
        None
    };
    if is_project_written && proposed_project_id.is_none() {
        return Err(DbError::BadData(
            "A Network Site Type cannot be moved to another project.".to_string(),
        ));
    }

    let proposed_parent_id = if is_parent_written {
        read_validated_relation_id(
            &update_by.data,
            PARENT_TYPE_KEYS,
            "parent Network Site Type",
            "Network Site Type",
        )?
    } else {
        None
    };

    let turn = if is_parent_written || is_becoming_unit_level {
        SiteTreeTurn::of_update(ctx, &mut update_by).await?
    } else {
        SiteTreeTurn::default()
    };
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
        ("parentNetworkSiteTypeId".to_string(), Value::Bool(true)),
        ("isUnitLevel".to_string(), Value::Bool(true)),
    ]);
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
        .await?;

    if let Some(ref target_project) = proposed_project_id {
        for row in &rows {
            let row_project = row.get("projectId").and_then(relation_id::read);
            if !row_project
                .as_deref()
                .is_some_and(|pid| same_id(pid, target_project))
            {
                return Err(DbError::BadData(
                    "A Network Site Type cannot be moved to another project.".to_string(),
                ));
            }
        }
    }

    if !is_parent_written && !is_becoming_unit_level {
        return Ok(OnUpdate::new(update_by));
    }

    if is_becoming_unit_level {
        let newly_unit: Vec<&PgRow> = rows
            .iter()
            .filter(|row| row.get("isUnitLevel").and_then(Value::as_bool) != Some(true))
            .collect();
        assert_types_can_become_unit_level(ctx.service, &newly_unit).await?;
    }

    if is_parent_written {
        let mut catalog_by_project: HashMap<String, Vec<PgRow>> = HashMap::new();
        for row in &rows {
            let (Some(id), Some(project_id)) = (
                row.get("_id").and_then(relation_id::read),
                row.get("projectId").and_then(relation_id::read),
            ) else {
                continue;
            };
            let current_parent_id = row
                .get("parentNetworkSiteTypeId")
                .and_then(relation_id::read);

            if let Some(ref proposed_parent) = proposed_parent_id {
                let project_key = norm_id(&project_id);
                if !catalog_by_project.contains_key(&project_key) {
                    let catalog = find_all_rows(
                        ctx.service,
                        "NetworkSiteType",
                        Map::from_iter([(
                            "projectId".to_string(),
                            Value::String(project_id.clone()),
                        )]),
                        Map::from_iter([
                            ("_id".to_string(), Value::Bool(true)),
                            ("parentNetworkSiteTypeId".to_string(), Value::Bool(true)),
                        ]),
                    )
                    .await?;
                    catalog_by_project.insert(project_key.clone(), catalog);
                }
                let catalog = catalog_by_project
                    .get(&project_key)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);

                assert_parent_is_valid(ctx, Some(&id), proposed_parent, &project_id, Some(catalog))
                    .await?;
                assert_existing_sites_would_not_invert(
                    ctx.service,
                    &id,
                    &project_id,
                    current_parent_id.as_deref(),
                    Some(proposed_parent.as_str()),
                    catalog,
                )
                .await?;
            }
        }
    }

    Ok(OnUpdate::with_carry_forward(
        update_by,
        CarryForward::new(turn),
    ))
}

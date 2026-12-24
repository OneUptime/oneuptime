//! Whoever subscribed to a whole group of a status page hears of what is added to it later
//! (#2019).
//!
//! A subscription names resources. The page's form offers them group by group, and a group that
//! is ticked there is kept as its resources: nothing says that the group was meant. So somebody
//! who has all the other resources of a group is taken to have ticked it, and gets a resource
//! that is put in it. Somebody who left one of them out picks their resources one by one, and
//! somebody who is subscribed to all resources hears of it already.

use super::*;

const GROUP_KEYS: [&str; 2] = ["statusPageGroupId", "statusPageGroup"];

/// Adds the resources `$1`, just put in their groups, to who subscribed to the rest of each. The
/// rest leaves out what came within the last minute: of several monitors that are added at once,
/// none has reached the subscribers when the others look.
const SUBSCRIBE_TO_THEM: &str = r#"
    WITH rest AS (
        SELECT added."_id" AS "added", others."_id" AS "other",
               COUNT(*) OVER (PARTITION BY added."_id") AS "size"
        FROM "StatusPageResource" added
        JOIN "StatusPageResource" others
          ON others."statusPageGroupId" = added."statusPageGroupId"
         AND others."statusPageId" = added."statusPageId"
         AND others."deletedAt" IS NULL
         AND others."createdAt" < now() - interval '1 minute'
         AND others."_id" <> ALL($1)
        WHERE added."_id" = ANY($1) AND added."deletedAt" IS NULL
    )
    INSERT INTO "StatusPageSubscriberStatusPageResource"
        ("statusPageSubscriberId", "statusPageResourceId")
    SELECT subscriber."_id", rest."added"
    FROM rest
    JOIN "StatusPageSubscriberStatusPageResource" picked
      ON picked."statusPageResourceId" = rest."other"
    JOIN "StatusPageSubscriber" subscriber
      ON subscriber."_id" = picked."statusPageSubscriberId"
     AND subscriber."deletedAt" IS NULL
     AND subscriber."isSubscribedToAllResources" = FALSE
    GROUP BY subscriber."_id", rest."added", rest."size"
    HAVING COUNT(*) = rest."size"
    ON CONFLICT DO NOTHING"#;

/// The resources an update puts in another group than the one they are in.
struct Regrouped(Vec<Uuid>);

/// Subscribes who picked a whole group to each resource that is put in it.
#[derive(Debug)]
pub(crate) struct GroupSubscribersHooks {
    postgres: Option<PgPool>,
}

impl GroupSubscribersHooks {
    pub(crate) fn new(postgres: Option<PgPool>) -> Self {
        Self { postgres }
    }

    /// The resource is on the page by now, so a failure is said in the log only.
    async fn subscribe_to(&self, resources: &[Uuid]) {
        let Some(pool) = self.postgres.as_ref().filter(|_| !resources.is_empty()) else {
            return;
        };
        let written = sqlx::query(SUBSCRIBE_TO_THEM).bind(resources);
        if let Err(error) = written.execute(pool).await {
            tracing::error!(
                %error,
                ?resources,
                "The subscribers of a status page's group could not be subscribed to what was added to it"
            );
        }
    }
}

#[async_trait]
impl ModelHooks for GroupSubscribersHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let resource = created.get("_id").and_then(relation_id::read);
        if let Some(resource) = resource.and_then(|id| Uuid::parse_str(&id).ok()) {
            self.subscribe_to(&[resource]).await;
        }
        Ok(created)
    }

    /// The Dashboard's form sends the group back on every save: only a resource that comes to
    /// another group is new there.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let group =
            relation_id::read_consistent(&update_by.data, &GROUP_KEYS, "Status Page Group")?;
        let Some(group) = group else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = object_of([("_id", json!(true)), ("statusPageGroupId", json!(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let id_of = |row: &PgRow, column: &str| row.get(column).and_then(relation_id::read);
        let regrouped = rows
            .iter()
            .filter(|row| {
                id_of(row, "statusPageGroupId").is_none_or(|old| !old.eq_ignore_ascii_case(&group))
            })
            .filter_map(|row| Uuid::parse_str(&id_of(row, "_id")?).ok())
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(Regrouped(regrouped)),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(Regrouped(mut resources)) = on_update.carry_forward.take() {
            resources.retain(|id| updated_ids.contains(id));
            self.subscribe_to(&resources).await;
        }
        Ok(())
    }
}

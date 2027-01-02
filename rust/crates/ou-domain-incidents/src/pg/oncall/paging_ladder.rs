//! A person's paging ladder, kept as the rules of the grid's cards. A save writes only what
//! differs (`PagingLadderService.applyLadder`): an open page remembers what it sent by the ids of
//! the rules, so rules written anew would page the person again.

use super::*;
use crate::state::PagingLadderRuleChange;
use ou_ai::setup_actions::ladder::{
    plan_save, read_paging_ladder, LadderCell, PagingLadderStep as LadderStep, RuleRow,
    RuleToCreate, RuleToUpdate,
};
use serde_json::Map;
use sqlx::PgConnection;
use tokio::sync::Semaphore;

/// The most rules a save leaves somebody with: one for each step, on each of its methods, on each
/// card. Whoever has more already may keep as many.
const MAX_RULES: usize = 10_000;

/// Whose turn it is to save a ladder. A save holds a database connection, also while it waits for
/// another save of the same ladder, so a few at a time leave the others to everybody else.
static TURNS: Semaphore = Semaphore::const_new(4);

const METHOD_NOT_USABLE_MESSAGE: &str = "A step names a notification method that is not verified, or is not theirs in this project. Verify it in Notification Methods, or choose another method, then save.";

/// The cards a ladder is saved on (`getPagingLadderCells`): every severity that is not archived,
/// for each kind of record.
async fn live_cards(
    conn: &mut PgConnection,
    project_id: Uuid,
) -> Result<Vec<LadderCell>, DomainError> {
    let mut cards = Vec::new();
    for (table, severity_column, of_incidents) in [
        ("IncidentSeverity", "incidentSeverityId", true),
        ("AlertSeverity", "alertSeverityId", false),
    ] {
        let severities: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{table}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" IS NOT TRUE
               ORDER BY "order", "createdAt""#
        )))
        .bind(project_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(failed)?;
        for (rule_type, is_incident) in LADDER_RULE_TYPES {
            if is_incident == of_incidents {
                cards.extend(severities.iter().map(|severity| LadderCell {
                    rule_type,
                    severity_column,
                    severity_id: severity.to_string(),
                    is_archived: false,
                }));
            }
        }
    }
    Ok(cards)
}

/// The person's rules of the grid's cards, as the database holds them.
async fn ladder_rules(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<Vec<Map<String, Value>>, DomainError> {
    let rule_types: Vec<&str> = LADDER_RULE_TYPES.iter().map(|(name, _)| *name).collect();
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"SELECT to_jsonb(r) FROM "UserNotificationRule" r
           WHERE r."projectId" = $1 AND r."userId" = $2 AND r."ruleType" = ANY($3)
             AND r."deletedAt" IS NULL
           ORDER BY r."createdAt", r."_id""#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(&rule_types)
    .fetch_all(conn)
    .await
    .map_err(failed)?;
    decode_all(rows)
}

/// A rule's row as the plan reads it.
fn rule_row(rule: &Map<String, Value>) -> Option<RuleRow> {
    let text = |column: &str| rule.get(column).and_then(Value::as_str).map(str::to_string);
    let method = METHOD_TABLES
        .iter()
        .find_map(|table| Some((table.column, text(table.column)?)));
    let (method_column, method_id) = method.unzip();
    Some(RuleRow {
        id: text("_id")?,
        rule_type: text("ruleType")?,
        incident_severity_id: text("incidentSeverityId"),
        alert_severity_id: text("alertSeverityId"),
        notify_after_minutes: rule
            .get("notifyAfterMinutes")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        is_opt_out: rule.get("isOptOut") == Some(&Value::Bool(true)),
        push_notification_level: text("pushNotificationLevel"),
        repeat_every_minutes: rule.get("repeatEveryMinutes").and_then(Value::as_i64),
        method_column,
        method_id,
    })
}

/// A wait or a repeat as its column keeps it.
fn minutes(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// Adds the rules that are missing, and answers their ids, in their order.
async fn create_rules(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    missing: &[RuleToCreate],
) -> Result<Vec<Uuid>, DomainError> {
    let mut ids = Vec::with_capacity(missing.len());
    let mut rows = Vec::with_capacity(missing.len());
    for rule in missing {
        let id = Uuid::new_v4();
        let mut row = json!({
            "_id": id,
            "ruleType": rule.rule_type,
            "notifyAfterMinutes": minutes(rule.notify_after_minutes),
            "pushNotificationLevel": rule.push_notification_level.as_deref().unwrap_or("Critical"),
            "repeatEveryMinutes": minutes(rule.repeat_every_minutes),
        });
        row[rule.severity_column] = json!(id_to_write(&rule.severity_id)?);
        row[rule.method_column] = json!(id_to_write(&rule.method_id)?);
        ids.push(id);
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(ids);
    }
    let named = ["incidentSeverityId", "alertSeverityId"].into_iter();
    let named = named.chain(METHOD_TABLES.iter().map(|table| table.column));
    let (columns, types): (Vec<String>, Vec<String>) = named
        .map(|column| (format!(r#""{column}""#), format!(r#""{column}" uuid"#)))
        .unzip();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "projectId", "userId", "ruleType", "notifyAfterMinutes",
               "pushNotificationLevel", "repeatEveryMinutes", {columns},
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           SELECT "_id", $1, $2, "ruleType", "notifyAfterMinutes",
               "pushNotificationLevel", "repeatEveryMinutes", {columns},
               1, '{SYSTEM_ACTOR}', now(), now()
           FROM jsonb_to_recordset($3::jsonb) AS rule(
               "_id" uuid, "ruleType" text, "notifyAfterMinutes" integer,
               "pushNotificationLevel" text, "repeatEveryMinutes" integer, {types}
           )"#,
        columns = columns.join(", "),
        types = types.join(", "),
    )))
    .bind(project_id)
    .bind(user_id)
    .bind(Value::Array(rows))
    .execute(conn)
    .await
    .map_err(failed)?;
    Ok(ids)
}

/// Changes rules in place, and answers what was written of each, in their order.
async fn update_rules(
    conn: &mut PgConnection,
    changed: &[RuleToUpdate],
) -> Result<Vec<Map<String, Value>>, DomainError> {
    let mut written = Vec::with_capacity(changed.len());
    let mut rows = Vec::with_capacity(changed.len());
    for rule in changed {
        let mut after = Map::new();
        if let Some(wait) = rule.notify_after_minutes {
            after.insert("notifyAfterMinutes".to_string(), json!(minutes(wait)));
        }
        if let Some(level) = &rule.push_notification_level {
            after.insert("pushNotificationLevel".to_string(), json!(level));
        }
        if let Some(repeat) = rule.repeat_every_minutes {
            after.insert("repeatEveryMinutes".to_string(), json!(minutes(repeat)));
        }
        let mut row = after.clone();
        row.insert("_id".to_string(), json!(id_to_write(&rule.id)?));
        written.push(after);
        rows.push(Value::Object(row));
    }
    if rows.is_empty() {
        return Ok(written);
    }
    sqlx::query(
        r#"UPDATE "UserNotificationRule" r
           SET "notifyAfterMinutes" = COALESCE(new."notifyAfterMinutes", r."notifyAfterMinutes"),
               "pushNotificationLevel" =
                   COALESCE(new."pushNotificationLevel", r."pushNotificationLevel"),
               "repeatEveryMinutes" = COALESCE(new."repeatEveryMinutes", r."repeatEveryMinutes"),
               "version" = r."version" + 1, "updatedAt" = now()
           FROM jsonb_to_recordset($1::jsonb) AS new(
               "_id" uuid, "notifyAfterMinutes" integer, "pushNotificationLevel" text,
               "repeatEveryMinutes" integer
           )
           WHERE r."_id" = new."_id""#,
    )
    .bind(Value::Array(rows))
    .execute(conn)
    .await
    .map_err(failed)?;
    Ok(written)
}

impl PgOnCallStore {
    /// The project's default ladder (`Project.defaultPagingLadder`, `readPagingLadderDefault`):
    /// each step a channel and a wait, and how a push of it sounds and repeats.
    pub(super) async fn get_default_paging_ladder_steps_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderSaveStep>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let stored: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "defaultPagingLadder" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let steps = stored.flatten();
        Ok(steps
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|step| {
                let channel = step.get("channel")?.as_str()?;
                let wait = step.get("notifyAfterMinutes")?.as_u64()?;
                let is_push = method_table(channel)?.channel == "Push";
                let level = step.get("pushNotificationLevel").and_then(Value::as_str);
                let repeat = step.get("repeatEveryMinutes").and_then(Value::as_u64);
                Some(PagingLadderSaveStep {
                    start_after_minutes: u32::try_from(wait).ok()?,
                    method_type: channel.to_string(),
                    method_id: None,
                    push_notification_level: level.filter(|_| is_push).map(str::to_string),
                    repeat_every_minutes: repeat
                        .filter(|_| is_push)
                        .and_then(|minutes| u32::try_from(minutes).ok()),
                })
            })
            .collect())
    }

    /// The person's ladder: the steps that most of their live cards hold (`readPagingLadder`).
    pub(super) async fn get_user_paging_ladder_steps_impl(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderSaveStep>, DomainError> {
        let (Some(project_id), Some(user_id)) = (uuid_of(project_id), uuid_of(user_id)) else {
            return Ok(Vec::new());
        };
        let mut conn = self.pool.acquire().await.map_err(failed)?;
        let cards = live_cards(&mut conn, project_id).await?;
        let rules = ladder_rules(&mut conn, project_id, user_id).await?;
        let rules: Vec<RuleRow> = rules.iter().filter_map(rule_row).collect();
        Ok(read_paging_ladder(&cards, &rules)
            .into_iter()
            .filter_map(|step| {
                let is_its = |table: &&MethodTable| table.column == step.method_column;
                Some(PagingLadderSaveStep {
                    start_after_minutes: u32::try_from(step.notify_after_minutes).ok()?,
                    method_type: METHOD_TABLES.iter().find(is_its)?.channel.to_string(),
                    method_id: Some(step.method_id),
                    push_notification_level: step.push_notification_level,
                    repeat_every_minutes: step
                        .repeat_every_minutes
                        .and_then(|minutes| u32::try_from(minutes).ok()),
                })
            })
            .collect())
    }

    /// `steps` with the methods they page: one that names none pages each method of its channel
    /// the person may be paged on, and one of a channel they have none of is left out. Refused
    /// where a step names a method that is not theirs, or not verified (#16605), or a custom
    /// channel that is off and not in their rules, and where they come to more than `most` rules on
    /// `cards`.
    async fn steps_by_method(
        &self,
        conn: &mut PgConnection,
        project_id: Uuid,
        user_id: Uuid,
        steps: &[PagingLadderSaveStep],
        cards: &[LadderCell],
        most: usize,
    ) -> Result<Vec<LadderStep>, DomainError> {
        // Whether this server pages numbers an admin added before they are verified (#12627). A
        // read that fails is a no: a number that might not be called is refused, not saved.
        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT COALESCE("allowUnverifiedAdminPhoneNotifications", FALSE)
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&mut *conn)
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
        let custom_channels_active = custom_channels_are_active(self.enterprise_features.as_ref());
        let not_usable = || DomainError::BadData(METHOD_NOT_USABLE_MESSAGE.to_string());

        // Each step, its channel, and the method it names.
        let mut asked = Vec::with_capacity(steps.len());
        for step in steps {
            let table = method_table(&step.method_type).ok_or_else(|| {
                DomainError::BadData(format!(
                    "{} is not a way OneUptime pages.",
                    step.method_type
                ))
            })?;
            let named = step.method_id.as_deref();
            let named = named
                .filter(|id| !id.trim().is_empty())
                .map(|id| uuid_of(id).ok_or_else(not_usable))
                .transpose()?;
            asked.push((step, table, named));
        }

        // What they page of each channel, read once however many steps are of it. More methods
        // than there may be rules need not be told apart.
        let mut usable: HashMap<&str, Vec<Uuid>> = HashMap::new();
        for table in &METHOD_TABLES {
            let of_channel = asked.iter().filter(|(_, of, _)| of.column == table.column);
            let of_channel: Vec<Option<Uuid>> = of_channel.map(|(_, _, named)| *named).collect();
            if of_channel.is_empty() {
                continue;
            }
            let is_every = of_channel.contains(&None);
            let named: Vec<Uuid> = of_channel.into_iter().flatten().collect();
            let methods: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT u.id::uuid FROM ({}) u WHERE $3 OR u.id::uuid = ANY($4)
                   ORDER BY u.id LIMIT $5"#,
                table.usable(allow_unverified_admin_phone, custom_channels_active)
            )))
            .bind(project_id)
            .bind(user_id)
            .bind(is_every)
            .bind(&named)
            .bind(is_every.then(|| i64::try_from(most).unwrap_or(i64::MAX).saturating_add(1)))
            .fetch_all(&mut *conn)
            .await
            .map_err(failed)?;
            usable.insert(table.column, methods);
        }

        let mut ladder = Vec::new();
        for (step, table, named) in &asked {
            let of_channel = usable.get(table.column).map_or(&[][..], Vec::as_slice);
            let methods = match named {
                Some(named) if of_channel.contains(named) => std::slice::from_ref(named),
                Some(_) => &[],
                None => of_channel,
            };
            if step.method_id.is_some() && methods.is_empty() {
                return Err(not_usable());
            }
            if (ladder.len() + methods.len()) * cards.len().max(1) > most {
                return Err(DomainError::BadData(format!(
                    "This ladder comes to more than {most} notification rules: one for each of its steps, on each notification method and for each severity. Take steps out of it, or remove notification methods that are not used, then save."
                )));
            }
            ladder.extend(methods.iter().map(|method| LadderStep {
                method_column: table.column,
                method_id: method.to_string(),
                notify_after_minutes: i64::from(step.start_after_minutes),
                push_notification_level: step.push_notification_level.clone(),
                repeat_every_minutes: step.repeat_every_minutes.map(i64::from),
            }));
        }
        Ok(ladder)
    }

    /// Saves a person's ladder: every live card then holds its steps and nothing else, but the
    /// `keep_cards`, which keep their own rules.
    pub(super) async fn apply_user_paging_ladder_impl(
        &self,
        project_id: &str,
        user_id: &str,
        steps: &[PagingLadderSaveStep],
        keep_cards: &[PagingLadderKeepCard],
    ) -> Result<PagingLadderSaveResult, DomainError> {
        let project_id = id_to_write(project_id)?;
        let user_id = id_to_write(user_id)?;
        let _turn = TURNS.acquire().await;
        let mut tx = self.begin().await?;
        // Two saves of one ladder at a time would both add what is missing.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("paging-ladder:{project_id}:{user_id}"))
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let mut cards = live_cards(&mut tx, project_id).await?;
        cards.retain(|card| {
            !keep_cards.iter().any(|kept| {
                kept.rule_type == card.rule_type
                    && kept.severity_id.eq_ignore_ascii_case(&card.severity_id)
            })
        });
        let mut rules = HashMap::new();
        let mut rows = Vec::new();
        for rule in ladder_rules(&mut tx, project_id, user_id).await? {
            if let Some(row) = rule_row(&rule) {
                rules.insert(row.id.clone(), rule);
                rows.push(row);
            }
        }
        let most = MAX_RULES.max(rows.len());
        let ladder = self
            .steps_by_method(&mut tx, project_id, user_id, steps, &cards, most)
            .await?;
        // They have no method of any step. Saved, it would delete all of their rules.
        if ladder.is_empty() && !steps.is_empty() {
            return Err(DomainError::BadData(METHOD_NOT_USABLE_MESSAGE.to_string()));
        }

        let plan = plan_save(&cards, &rows, &ladder);
        let created = create_rules(&mut tx, project_id, user_id, &plan.create).await?;
        let mut changes: Vec<PagingLadderRuleChange> = created
            .into_iter()
            .map(|id| PagingLadderRuleChange::Created {
                rule_id: id.to_string(),
            })
            .collect();
        let written = update_rules(&mut tx, &plan.update).await?;
        for (rule, after) in plan.update.iter().zip(written) {
            let mut before = rules.remove(&rule.id).unwrap_or_default();
            before.retain(|column, _| after.contains_key(column));
            changes.push(PagingLadderRuleChange::Updated {
                rule_id: rule.id.clone(),
                before,
                after,
            });
        }
        sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "_id" = ANY($1)"#)
            .bind(ids_to_write(&plan.delete)?)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        for rule_id in &plan.delete {
            changes.push(PagingLadderRuleChange::Deleted {
                rule_id: rule_id.clone(),
                rule: rules.remove(rule_id).unwrap_or_default(),
            });
        }
        tx.commit().await.map_err(failed)?;
        Ok(PagingLadderSaveResult {
            created_count: plan.create.len(),
            updated_count: plan.update.len(),
            deleted_count: plan.delete.len(),
            unchanged_count: plan.unchanged_count,
            changes,
        })
    }
}

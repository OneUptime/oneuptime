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

async fn create_rule(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    rule: &RuleToCreate,
) -> Result<Uuid, DomainError> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "projectId", "userId", "ruleType", "notifyAfterMinutes",
               "{severity}", "{method}", "pushNotificationLevel", "repeatEveryMinutes",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, COALESCE($7, 'Critical'), $8,
               1, '{SYSTEM_ACTOR}', now(), now())
           RETURNING "_id""#,
        severity = rule.severity_column,
        method = rule.method_column,
    )))
    .bind(project_id)
    .bind(user_id)
    .bind(rule.rule_type)
    .bind(i32::try_from(rule.notify_after_minutes).unwrap_or(i32::MAX))
    .bind(id_to_write(&rule.severity_id)?)
    .bind(id_to_write(&rule.method_id)?)
    .bind(rule.push_notification_level.as_deref())
    .bind(i32::try_from(rule.repeat_every_minutes).unwrap_or(i32::MAX))
    .fetch_one(conn)
    .await
    .map_err(failed)
}

/// Changes a rule in place, and answers what was written.
async fn update_rule(
    conn: &mut PgConnection,
    rule: &RuleToUpdate,
) -> Result<Map<String, Value>, DomainError> {
    let written = [
        (
            "notifyAfterMinutes",
            rule.notify_after_minutes.map(Value::from),
        ),
        (
            "pushNotificationLevel",
            rule.push_notification_level.clone().map(Value::from),
        ),
        (
            "repeatEveryMinutes",
            rule.repeat_every_minutes.map(Value::from),
        ),
    ];
    let minutes = |value: Option<i64>| value.map(|it| i32::try_from(it).unwrap_or(i32::MAX));
    sqlx::query(
        r#"UPDATE "UserNotificationRule"
           SET "notifyAfterMinutes" = COALESCE($2, "notifyAfterMinutes"),
               "pushNotificationLevel" = COALESCE($3, "pushNotificationLevel"),
               "repeatEveryMinutes" = COALESCE($4, "repeatEveryMinutes"),
               "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(id_to_write(&rule.id)?)
    .bind(minutes(rule.notify_after_minutes))
    .bind(rule.push_notification_level.as_deref())
    .bind(minutes(rule.repeat_every_minutes))
    .execute(conn)
    .await
    .map_err(failed)?;
    Ok(written
        .into_iter()
        .filter_map(|(column, value)| Some((column.to_string(), value?)))
        .collect())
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
    /// channel that is off and not in their rules.
    async fn steps_by_method(
        &self,
        conn: &mut PgConnection,
        project_id: Uuid,
        user_id: Uuid,
        steps: &[PagingLadderSaveStep],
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

        let mut ladder = Vec::new();
        for step in steps {
            let table = method_table(&step.method_type).ok_or_else(|| {
                DomainError::BadData(format!(
                    "{} is not a way OneUptime pages.",
                    step.method_type
                ))
            })?;
            let not_usable = || DomainError::BadData(METHOD_NOT_USABLE_MESSAGE.to_string());
            let named = step.method_id.as_deref();
            let named = named.filter(|id| !id.trim().is_empty());
            let named = named
                .map(|id| uuid_of(id).ok_or_else(not_usable))
                .transpose()?;
            let methods: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT u.id::uuid FROM ({}) u WHERE $3::uuid IS NULL OR u.id::uuid = $3
                   ORDER BY u.id"#,
                table.usable(allow_unverified_admin_phone, custom_channels_active)
            )))
            .bind(project_id)
            .bind(user_id)
            .bind(named)
            .fetch_all(&mut *conn)
            .await
            .map_err(failed)?;
            if step.method_id.is_some() && methods.is_empty() {
                return Err(not_usable());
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
        let mut tx = self.begin().await?;
        // Two saves of one ladder at a time would both add what is missing.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("paging-ladder:{project_id}:{user_id}"))
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let ladder = self
            .steps_by_method(&mut tx, project_id, user_id, steps)
            .await?;
        // They have no method of any step. Saved, it would delete all of their rules.
        if ladder.is_empty() && !steps.is_empty() {
            return Err(DomainError::BadData(METHOD_NOT_USABLE_MESSAGE.to_string()));
        }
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

        let plan = plan_save(&cards, &rows, &ladder);
        let mut changes = Vec::new();
        for rule in &plan.create {
            let id = create_rule(&mut tx, project_id, user_id, rule).await?;
            changes.push(PagingLadderRuleChange::Created {
                rule_id: id.to_string(),
            });
        }
        for rule in &plan.update {
            let after = update_rule(&mut tx, rule).await?;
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

//! A rule is never widened to everything by a delete (Node's `RuleEmptiedLimits`, #9066): a
//! rule limited through a list to records that are all deleted is switched off by the delete,
//! with a note of why, and is switched on again only once its list says something again - on
//! PostgreSQL, through `PgService`, as every delete and update goes.

use ou_db_pg::rule_emptied_limits::{
    lists_holding, read_rule_emptied_limits, rule_limit_lists,
    switch_off_rules_limited_only_to_deleted_records, RuleLimitListKind,
};
use ou_db_pg::testing::until_a_statement_waits;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, RecordingAuditEmitter,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const BLUE: &str = "22222222-2222-4222-8222-222222222222";
const RED: &str = "33333333-3333-4333-8333-333333333333";
const OWNER: &str = "44444444-4444-4444-8444-444444444444";
const ONLY_BLUE: &str = "a1111111-1111-4111-8111-111111111111";
const BLUE_OR_RED: &str = "a2222222-2222-4222-8222-222222222222";
const BLUE_BY_CONDITIONS: &str = "a3333333-3333-4333-8333-333333333333";
const OFF_ALREADY: &str = "a4444444-4444-4444-8444-444444444444";
const AI_RULE: &str = "b1111111-1111-4111-8111-111111111111";
const RUNBOOK: &str = "c1111111-1111-4111-8111-111111111111";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("not an object: {other}")),
    }
}

async fn run(pool: &PgPool, statements: &[String]) -> Result<(), sqlx::Error> {
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A project, its Blue and Red labels, a person, and four on-call rules limited to its
/// incidents' labels: to Blue alone, to Blue or Red, to Blue but with conditions of its own, and
/// one to Blue switched off already.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let rule = |id: &str, name: &str, enabled: bool, criteria: &str| {
        format!("INSERT INTO \"IncidentOnCallRule\" (_id, version, \"projectId\", name, \"isEnabled\", criteria) VALUES ('{id}', 1, '{PROJECT}', '{name}', {enabled}, {criteria})")
    };
    let link = |rule: &str, label: &str| {
        format!("INSERT INTO \"IncidentOnCallRuleIncidentLabel\" (\"incidentOnCallRuleId\", \"labelId\") VALUES ('{rule}', '{label}')")
    };
    run(
        pool,
        &[
            format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
            format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{BLUE}', 1, '{PROJECT}', 'Blue', 'blue', '#0000ff')"),
            format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{RED}', 1, '{PROJECT}', 'Red', 'red', '#ff0000')"),
            format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
            rule(ONLY_BLUE, "Page for Blue", true, "NULL"),
            rule(BLUE_OR_RED, "Page for Blue or Red", true, "NULL"),
            rule(BLUE_BY_CONDITIONS, "Page by conditions", true, "'{\"version\": 1, \"groups\": []}'::jsonb"),
            rule(OFF_ALREADY, "Paused for Blue", false, "NULL"),
            link(ONLY_BLUE, BLUE),
            link(BLUE_OR_RED, BLUE),
            link(BLUE_OR_RED, RED),
            link(BLUE_BY_CONDITIONS, BLUE),
            link(OFF_ALREADY, BLUE),
        ],
    )
    .await
}

/// A person holding `ProjectOwner` in the project.
fn project_owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A rule's switch and its note.
async fn rule_state(
    pool: &PgPool,
    rule_table: &str,
    id: &str,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    let sql =
        format!("SELECT \"isEnabled\", \"emptiedLimits\" FROM \"{rule_table}\" WHERE _id = $1");
    let (enabled, note): (bool, Option<Value>) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(Uuid::parse_str(id)?)
        .fetch_one(pool)
        .await?;
    Ok((enabled, note.unwrap_or(Value::Null)))
}

/// The service on `pool`, its audit log kept in `audit`.
fn service(pool: &PgPool, audit: &Arc<RecordingAuditEmitter>) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        },
    )
}

#[test]
fn every_list_a_rule_can_be_limited_to_has_its_join_table() -> TestResult {
    // Node's RULE_CRITERIA_FIELDS_BY_MODEL, as the TypeScript has it.
    let fixture: BTreeMap<String, Vec<String>> = serde_json::from_str(include_str!(
        "../../../ou-model-hooks/src/rule_criteria_fields_by_model.json"
    ))?;
    let lists = rule_limit_lists();
    let mut found = 0;
    for (rule_table, fields) in &fixture {
        let rule = table(rule_table)?;
        for field in fields {
            let is_list = rule.relations().iter().any(|relation| {
                relation.property_name == field.as_str()
                    && relation.relation_type == "many-to-many"
                    && relation.join_table.is_some()
            });
            let listed = lists.iter().any(|list| {
                list.rule_table == rule_table.as_str()
                    && list.list == field.as_str()
                    && list.kind == RuleLimitListKind::Match
            });
            assert_eq!(is_list, listed, "{rule_table}.{field}");
            found += usize::from(listed);
        }
    }
    // The AI rule's scope lists, where an empty list lets it use everything.
    for list in ["runbooks", "codeRepositories", "externalMcpServers"] {
        assert!(lists
            .iter()
            .any(|found| found.rule_table == "AutoRemediationRule"
                && found.list == list
                && found.kind == RuleLimitListKind::Scope));
    }
    assert_eq!(lists.len(), found + 3);
    // Each is a join table of the rule and the record, with both columns, in the schema the
    // database is made with.
    let schema = include_str!("../../baseline/schema.sql");
    for list in lists {
        let start = format!("CREATE TABLE public.\"{}\" (", list.join_table);
        let join = schema
            .split(start.as_str())
            .nth(1)
            .and_then(|rest| rest.split(");").next())
            .ok_or_else(|| format!("no join table {}", list.join_table))?;
        for column in [&list.rule_column, &list.record_column] {
            assert!(
                join.contains(&format!("\"{column}\" uuid NOT NULL")),
                "{}.{column}",
                list.join_table
            );
        }
        let rule = table(list.rule_table)?;
        for column in ["isEnabled", "criteria", "emptiedLimits", "projectId"] {
            assert!(
                rule.columns().iter().any(|found| found.name == column),
                "{}.{column}",
                list.rule_table
            );
        }
    }
    assert!(lists_holding("Label").len() > 100);
    assert!(lists_holding("Incident").is_empty());
    Ok(())
}

#[tokio::test]
async fn the_last_label_a_rule_was_limited_to_switches_it_off_when_it_is_deleted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(&pool, &audit);
    let owner = project_owner();

    service
        .delete_one_by_id(table("Label")?, Uuid::parse_str(BLUE)?, false, &owner)
        .await?;

    // The rule limited to Blue alone is off, and says why.
    let (enabled, note) = rule_state(&pool, "IncidentOnCallRule", ONLY_BLUE).await?;
    assert!(!enabled);
    let entries = read_rule_emptied_limits(&note);
    assert_eq!(entries.len(), 1, "{note}");
    assert_eq!(entries[0].list, "incidentLabels");
    assert_eq!(entries[0].names, vec!["Blue".to_string()]);
    assert_eq!(entries[0].count, 1);
    assert!(entries[0].switched_off);
    // One that keeps Red, and one its own conditions decide, are left as they are.
    assert_eq!(
        rule_state(&pool, "IncidentOnCallRule", BLUE_OR_RED).await?,
        (true, Value::Null)
    );
    assert_eq!(
        rule_state(&pool, "IncidentOnCallRule", BLUE_BY_CONDITIONS).await?,
        (true, Value::Null)
    );
    // One off already is noted, and stays off.
    let (enabled, note) = rule_state(&pool, "IncidentOnCallRule", OFF_ALREADY).await?;
    assert!(!enabled);
    let entries = read_rule_emptied_limits(&note);
    assert_eq!(entries.len(), 1, "{note}");
    assert!(!entries[0].switched_off);
    // Each is in its audit log, changed by whoever deleted the label, in its project: its switch
    // and its note, from what they were.
    let updates = audit.updates();
    assert_eq!(updates.len(), 2, "{updates:?}");
    for (rule, was_enabled) in [(ONLY_BLUE, true), (OFF_ALREADY, false)] {
        let update = updates
            .iter()
            .find(|update| update.event.record_id == rule)
            .ok_or_else(|| format!("{rule} is not in the audit log"))?;
        assert_eq!(update.event.table_name, "IncidentOnCallRule");
        assert_eq!(update.event.operation, "update");
        assert_eq!(update.event.user_id.as_deref(), Some(OWNER));
        assert_eq!(update.event.tenant_id.as_deref(), Some(PROJECT));
        let (_, note) = rule_state(&pool, "IncidentOnCallRule", rule).await?;
        assert_eq!(
            Value::Object(update.before.clone()),
            json!({ "isEnabled": was_enabled, "emptiedLimits": null })
        );
        assert_eq!(
            Value::Object(update.after.clone()),
            json!({ "isEnabled": false, "emptiedLimits": note })
        );
        assert_eq!(update.include_columns, ["isEnabled", "emptiedLimits"]);
    }

    // Switched on as it is, it would page for every incident: refused, nothing written, however
    // the switch is sent.
    let rules = table("IncidentOnCallRule")?;
    let only_blue = Uuid::parse_str(ONLY_BLUE)?;
    let on = [
        json!(true),
        json!("true"),
        json!("1"),
        json!("yes"),
        json!(1),
    ];
    for switch in on {
        let refused = service
            .update_one_by_id(
                rules,
                only_blue,
                object(json!({ "isEnabled": switch }))?,
                None,
                &owner,
            )
            .await;
        let Err(DbError::BadData(words)) = refused else {
            return Err(format!("switching on ({switch}) was not refused: {refused:?}").into());
        };
        assert!(
            words.contains(
                "because every record it was limited to in Incident Labels was deleted: Blue."
            ),
            "{words}"
        );
        assert!(
            words.contains("send incidentLabels with the update"),
            "{words}"
        );
        assert!(!rule_state(&pool, "IncidentOnCallRule", ONLY_BLUE).await?.0);
    }

    // Switched on with what its list holds now, it is on, and its note goes.
    service
        .update_one_by_id(
            rules,
            only_blue,
            object(json!({ "isEnabled": true, "incidentLabels": [RED] }))?,
            None,
            &owner,
        )
        .await?;
    assert_eq!(
        rule_state(&pool, "IncidentOnCallRule", ONLY_BLUE).await?,
        (true, Value::Null)
    );
    Ok(())
}

/// Two lists of one rule emptied at the same moment: the note of the first is there once the second
/// writes its own, and both are kept.
#[tokio::test]
async fn a_note_written_at_the_same_moment_is_kept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::new(RecordingAuditEmitter::default()));
    let owner = project_owner();
    let monitors = json!({
        "list": "monitors", "names": ["API"], "count": 1,
        "deletedAt": "2026-01-02T03:04:05.000Z", "switchedOff": true,
    });
    let mut other = pool.begin().await?;
    sqlx::query(
        r#"UPDATE "IncidentOnCallRule" SET "isEnabled" = false, "emptiedLimits" = $2
           WHERE _id = $1"#,
    )
    .bind(Uuid::parse_str(ONLY_BLUE)?)
    .bind(json!([monitors]))
    .execute(&mut *other)
    .await?;

    let delete = service.delete_one_by_id(table("Label")?, Uuid::parse_str(BLUE)?, false, &owner);
    let let_go = async {
        until_a_statement_waits(&pool).await?;
        other.commit().await?;
        TestResult::Ok(())
    };
    let (deleted, let_go) = tokio::join!(delete, let_go);
    let_go?;
    deleted?;

    let (enabled, note) = rule_state(&pool, "IncidentOnCallRule", ONLY_BLUE).await?;
    assert!(!enabled);
    let lists: Vec<_> = read_rule_emptied_limits(&note)
        .into_iter()
        .map(|entry| (entry.list, entry.names, entry.switched_off))
        .collect();
    let of = |list: &str, name: &str| (list.to_string(), vec![name.to_string()], true);
    assert_eq!(lists, [of("monitors", "API"), of("incidentLabels", "Blue")]);
    Ok(())
}

/// A server that comes from before deletes switched such rules off does it for them as it moves
/// over: a rule whose list holds deleted records alone is off, with the note a delete would have
/// left. A rule that still names a record, or has conditions of its own, stays as it is, and so
/// does everything when it is done again.
#[tokio::test]
async fn rules_that_name_only_records_deleted_before_are_switched_off_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let delete = |label: &str| {
        [format!(
            "UPDATE \"Label\" SET \"deletedAt\" = '2026-01-02T03:04:05Z' WHERE _id = '{label}'"
        )]
    };
    let rules = [ONLY_BLUE, BLUE_OR_RED, BLUE_BY_CONDITIONS, OFF_ALREADY];
    let states = || async {
        let mut states = Vec::new();
        for rule in rules {
            let (is_on, note) = rule_state(&pool, "IncidentOnCallRule", rule).await?;
            states.push((is_on, note));
        }
        Ok::<_, Box<dyn std::error::Error>>(states)
    };
    let note = |names: &[&str], switched_off: bool| {
        json!([{
            "list": "incidentLabels", "names": names, "count": names.len(),
            "deletedAt": "2026-01-02T03:04:05.000Z", "switchedOff": switched_off,
        }])
    };
    let untouched = || (true, Value::Null);
    assert_eq!(
        switch_off_rules_limited_only_to_deleted_records(&pool).await?,
        0
    );

    run(&pool, &delete(BLUE)).await?;
    let blue_is_gone = [
        (false, note(&["Blue"], true)),
        untouched(),
        untouched(),
        (false, note(&["Blue"], false)),
    ];
    for noted in [2, 0] {
        assert_eq!(
            switch_off_rules_limited_only_to_deleted_records(&pool).await?,
            noted
        );
        assert_eq!(states().await?, blue_is_gone);
    }

    run(&pool, &delete(RED)).await?;
    assert_eq!(
        switch_off_rules_limited_only_to_deleted_records(&pool).await?,
        1
    );
    let [only_blue, _, by_conditions, off_already] = blue_is_gone;
    let both = (false, note(&["Blue", "Red"], true));
    assert_eq!(
        states().await?,
        [only_blue, both, by_conditions, off_already]
    );
    Ok(())
}

#[tokio::test]
async fn an_ai_rule_that_may_use_one_runbook_is_switched_off_when_the_runbook_is_deleted(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    // An AI rule with conditions of its own, that may run one runbook: an empty list of
    // runbooks lets it run any of the project's, whatever its conditions are.
    run(
        &pool,
        &[
            format!("INSERT INTO \"Runbook\" (_id, version, \"projectId\", name, slug) VALUES ('{RUNBOOK}', 1, '{PROJECT}', 'Restart the cache', 'restart-the-cache')"),
            format!("INSERT INTO \"AutoRemediationRule\" (_id, version, \"projectId\", name, \"triggerEntityType\", \"isEnabled\", criteria) VALUES ('{AI_RULE}', 1, '{PROJECT}', 'Fix the cache', 'Incident', true, '{{\"version\": 1, \"groups\": []}}'::jsonb)"),
            format!("INSERT INTO \"AutoRemediationRuleRunbook\" (\"autoRemediationRuleId\", \"runbookId\") VALUES ('{AI_RULE}', '{RUNBOOK}')"),
            // A delete PostgreSQL refuses, as one a record still in use makes refused.
            "CREATE FUNCTION refuse_runbook_delete() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'still in use'; END $$ LANGUAGE plpgsql".to_string(),
            "CREATE TRIGGER refuse_runbook_delete BEFORE DELETE ON \"Runbook\" FOR EACH ROW EXECUTE FUNCTION refuse_runbook_delete()".to_string(),
        ],
    )
    .await?;
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(&pool, &audit);
    let owner = project_owner();
    let runbooks = table("Runbook")?;
    let runbook = Uuid::parse_str(RUNBOOK)?;

    // The delete fails: the rule is put back as it was.
    let failed = service
        .delete_one_by_id(runbooks, runbook, false, &owner)
        .await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(
        rule_state(&pool, "AutoRemediationRule", AI_RULE).await?,
        (true, Value::Null)
    );

    // The delete goes through: the rule is off, its note names the runbook.
    run(
        &pool,
        &["DROP TRIGGER refuse_runbook_delete ON \"Runbook\"".to_string()],
    )
    .await?;
    service
        .delete_one_by_id(runbooks, runbook, false, &owner)
        .await?;
    let (enabled, note) = rule_state(&pool, "AutoRemediationRule", AI_RULE).await?;
    assert!(!enabled);
    let entries = read_rule_emptied_limits(&note);
    assert_eq!(entries.len(), 1, "{note}");
    assert_eq!(entries[0].list, "runbooks");
    assert_eq!(entries[0].names, vec!["Restart the cache".to_string()]);
    // Its conditions do not let it be switched on with no runbook to limit it.
    let refused = service
        .update_one_by_id(
            table("AutoRemediationRule")?,
            Uuid::parse_str(AI_RULE)?,
            object(json!({ "isEnabled": true }))?,
            None,
            &owner,
        )
        .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(words)) if words.contains("in Runbooks was deleted: Restart the cache.")),
        "{refused:?}"
    );
    Ok(())
}

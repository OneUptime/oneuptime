//! Rules and settings that can never work are refused as they are saved, in the words Node used
//! (#17002).
//!
//! `refused_settings.tsv` is what an audit of this server found: it sent every field of every
//! kind of record values the field cannot work with, to Node and to this server, and kept those
//! Node refused and this server saved. A line holds, between tabs: the record, its field, the
//! value as JSON (nothing where the field is left out), the writes it is sent with, what else the
//! new record or the stored one has (`{"id of": "User"}` is the stored user's ID), how the answer
//! starts, and, on a line that is not sent, why.

use std::collections::BTreeMap;
use std::sync::Arc;

use ou_app::database::{register_model_hooks, workflow_hook_deps};
use ou_config::EnvSource;
use ou_db_pg::metadata::{find_column, find_relation, find_table};
use ou_db_pg::{
    BillingPlanGateRegistry, DbError, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::state_order::{StateListDefinition, STATE_LISTS};
use ou_model_hooks::ModelHookDeps;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::TestResult;

/// A value a record is written with, and how it is refused.
struct Line {
    record: &'static str,
    field: &'static str,
    value: Option<Value>,
    writes: &'static str,
    beside: PgRow,
    answer: &'static str,
}

/// The lines that are sent.
fn lines() -> TestResult<Vec<Line>> {
    let mut lines = Vec::new();
    for text in include_str!("refused_settings.tsv").lines().skip(1) {
        let cells: Vec<&'static str> = text.split('\t').collect();
        let [record, field, value, writes, beside, answer, left_out] = cells[..] else {
            return Err(format!("not seven cells: {text}").into());
        };
        if !left_out.is_empty() {
            continue;
        }
        let value = (!value.is_empty())
            .then(|| serde_json::from_str(value))
            .transpose()?;
        let beside = if beside.is_empty() {
            PgRow::new()
        } else {
            serde_json::from_str(beside)?
        };
        lines.push(Line {
            record,
            field,
            value,
            writes,
            beside,
            answer,
        });
    }
    Ok(lines)
}

/// The rules' conditions that are none, and how each is refused.
fn conditions_that_are_none() -> [(Value, &'static str); 5] {
    const NO_OBJECT: &str = "Rule criteria must be an object.";
    const NO_VERSION: &str = "Rule criteria schemaVersion must be 1.";
    [
        (json!("text"), NO_OBJECT),
        (json!(5), NO_OBJECT),
        (json!([]), NO_OBJECT),
        (json!({}), NO_VERSION),
        (
            json!({ "schemaVersion": 2, "filterCondition": "All", "filters": [] }),
            NO_VERSION,
        ),
    ]
}

/// A project with one record of every kind, written through the app's own hooks.
struct World {
    _db: TestPgDatabase,
    svc: PgService,
    ids: BTreeMap<String, String>,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let deps = ModelHookDeps::new().with_postgres(pool.clone());
        let workflow = workflow_hook_deps(&EnvSource::default(), &pool);
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &deps, &workflow)?;
        let config = PgServiceConfig {
            encryption_secret: "refused-settings-secret".to_string(),
            hooks,
            ..PgServiceConfig::default()
        };
        let ids = seed(&pool).await?;
        let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool, None)), config);
        let world = Self { _db: db, svc, ids };
        world.add_what_lines_need().await?;
        Ok(Some(world))
    }

    /// What some lines need beside one record of every kind: a list of statuses has an order, a
    /// new maintenance event has a state to start in, and a device is somebody's.
    async fn add_what_lines_need(&self) -> TestResult {
        for (list, name, kind) in [
            (
                "IncidentPostmortemStatus",
                "Not Started",
                "isNotStartedStatus",
            ),
            ("SecurityCaseStatus", "New", "isNewStatus"),
        ] {
            let table = find_table(list).ok_or_else(|| format!("no table {list}"))?;
            let first = object(json!({
                "projectId": self.id("Project"),
                "name": name,
                "slug": "first",
                "color": "#ff0000",
                "order": 2,
                kind: true,
            }));
            let root = InteractionProps::root_no_hooks();
            let added = self.svc.create(table, first, &root, Vec::new()).await;
            added.map_err(|error| format!("{list} {name}: {error}"))?;
        }
        let starts = object(json!({ "isScheduledState": true }));
        self.give("ScheduledMaintenanceState", starts).await?;
        let somebodys = object(json!({ "userId": self.id("User") }));
        self.give("UserPush", somebodys).await
    }

    /// Writes `has` into the stored `record`, whatever its hooks would say.
    async fn give(&self, record: &str, has: PgRow) -> TestResult {
        let table = find_table(record).ok_or_else(|| format!("no table {record}"))?;
        let query = object(json!({ "_id": self.id(record) }));
        let has = UpdateBy::new(query, has, InteractionProps::root_no_hooks());
        let given = self.svc.update_by(table, has).await;
        given.map_err(|error| format!("{record} cannot have what its line says: {error}"))?;
        Ok(())
    }

    /// Gives the project the entries of `list` that every project starts with, one of each
    /// built-in kind called what it is, and takes the marks of those it has.
    async fn add_built_in_entries(&self, list: &StateListDefinition) -> TestResult {
        let table = find_table(list.table).ok_or_else(|| format!("no table {}", list.table))?;
        let project = self.id("Project");
        let kinds = list.built_ins.iter();
        let no_mark = kinds.map(|kind| (kind.flag.to_string(), json!(false)));
        let every_entry = UpdateBy::new(
            object(json!({ "projectId": project })),
            no_mark.collect(),
            InteractionProps::root_no_hooks(),
        );
        self.svc.update_by(table, every_entry).await?;
        for (order, kind) in (2..).zip(list.built_ins) {
            let entry = object(json!({
                "projectId": project,
                "name": kind.role,
                "color": "#ff0000",
                (list.order_column): order,
                (kind.flag): true,
            }));
            let root = InteractionProps::root();
            self.svc.create(table, entry, &root, Vec::new()).await?;
        }
        Ok(())
    }

    fn id(&self, record: &str) -> &str {
        self.ids.get(record).map_or("", String::as_str)
    }

    /// The project's owner, as a request of theirs is made.
    fn owner(&self) -> InteractionProps {
        let project = self.id("Project");
        let mut props = InteractionProps::for_user(self.id("User"), Some(project));
        props.current_plan = Some(PlanType::Enterprise);
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
        });
        props.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    /// What a new `record` with `more` is answered. It has every field a create must give, and
    /// other names than the stored one.
    async fn create(&self, record: &str, more: PgRow) -> TestResult<String> {
        self.create_as(&self.owner(), record, more).await
    }

    async fn create_as(
        &self,
        by: &InteractionProps,
        record: &str,
        more: PgRow,
    ) -> TestResult<String> {
        let table = find_table(record).ok_or_else(|| format!("no table {record}"))?;
        let mut data = PgRow::new();
        for column in table.columns() {
            let is_given =
                column.required && !column.computed && !column.create_permissions().is_empty();
            if is_given || column.name == "projectId" {
                let relation = table
                    .relations()
                    .iter()
                    .find(|relation| relation.join_column == Some(column.name));
                let value = match relation {
                    Some(relation) => json!(self.id(relation.target_table)),
                    None => a_value(record, column.name, column.sql_type, "new"),
                };
                data.insert(column.name.to_string(), value);
            }
        }
        for (column, value) in more {
            data.insert(column, value);
        }
        data.retain(|_, value| value != &json!({ "leave": "out" }));
        let created = self.svc.create(table, data, by, Vec::new()).await;
        Ok(answer(created))
    }

    /// What an update of the stored `record`, which has `has`, is answered.
    async fn update(&self, record: &str, has: &PgRow, written: PgRow) -> TestResult<String> {
        if !has.is_empty() {
            self.give(record, has.clone()).await?;
        }
        self.update_as(self.owner(), record, written).await
    }

    async fn update_as(
        &self,
        by: InteractionProps,
        record: &str,
        written: PgRow,
    ) -> TestResult<String> {
        let query = json!({ "_id": self.id(record) });
        self.update_of(by, record, query, written).await
    }

    /// What an update of the `record` called `name` is answered.
    async fn update_called(&self, record: &str, name: &str, written: PgRow) -> TestResult<String> {
        let query = json!({ "projectId": self.id("Project"), "name": name });
        self.update_of(self.owner(), record, query, written).await
    }

    async fn update_of(
        &self,
        by: InteractionProps,
        record: &str,
        query: Value,
        written: PgRow,
    ) -> TestResult<String> {
        let table = find_table(record).ok_or_else(|| format!("no table {record}"))?;
        let update = UpdateBy::new(object(query), written, by);
        Ok(match self.svc.update_by(table, update).await {
            Ok(0) => "no such record".to_string(),
            updated => answer(updated),
        })
    }
}

/// What a write was refused with, as the caller's own mistake.
fn answer<T>(result: Result<T, DbError>) -> String {
    match result {
        Ok(_) => "saved".to_string(),
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("{other:?}"),
    }
}

fn object(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A value `column` of `table` takes: one it allows, or else one of its type.
fn a_value(table: &str, column: &str, sql_type: &str, age: &str) -> Value {
    let described = find_table(table).and_then(|table| find_column(table, column));
    if let Some(allowed) = described.and_then(|column| column.allowed_values().first()) {
        return json!(allowed);
    }
    let kind = described
        .and_then(|column| column.column_type)
        .unwrap_or_default();
    match (kind, sql_type) {
        ("Color", _) => json!("#ff0000"),
        ("Email", _) => json!(format!("{age}@example.com")),
        ("URL" | "Short URL" | "Long URL", _) => json!(format!("https://example.com/{age}")),
        ("Phone", _) => json!("+15555550100"),
        ("Monitor Type", _) => json!("Manual"),
        ("Domain", _) => json!(format!("{age}.example.com")),
        ("Version", _) => json!("1.0.0"),
        ("Custom Field Type", _) => json!("Text"),
        ("Permission", _) => json!("ReadProjectIncident"),
        (_, "uuid") => json!("00000000-0000-4000-8000-ffffffffffff"),
        (_, "bool" | "boolean") => json!(false),
        (
            _,
            "int2" | "int4" | "int8" | "smallint" | "integer" | "bigint" | "numeric" | "decimal"
            | "float8",
        ) => json!(1),
        (_, "timestamptz" | "timestamp" | "date") => json!("2026-03-01T10:00:00.000Z"),
        (_, "jsonb" | "json") => json!({}),
        // An OpenID Connect provider's: refused without that word.
        _ if column == "scopes" => json!("openid email"),
        _ => json!(format!("{age} {column}")),
    }
}

/// One record of every kind, each naming the others it has to: their ids by table.
async fn seed(pool: &PgPool) -> TestResult<BTreeMap<String, String>> {
    type Column = (String, String, String, Option<i32>);
    let columns: Vec<Column> = sqlx::query_as(
        r#"SELECT table_name::text, column_name::text, udt_name::text, character_maximum_length::int4
           FROM information_schema.columns
           WHERE table_schema = 'public' AND table_name <> 'GlobalConfig'
             AND (is_nullable = 'NO' AND column_default IS NULL
                  OR column_name IN ('_id', 'projectId'))
           ORDER BY 1, ordinal_position"#,
    )
    .fetch_all(pool)
    .await?;
    let mut tables: BTreeMap<String, Vec<Column>> = BTreeMap::new();
    for column in columns {
        if find_table(&column.0).is_some() {
            tables.entry(column.0.clone()).or_default().push(column);
        }
    }
    let mut ids: BTreeMap<String, String> = tables
        .keys()
        .enumerate()
        .map(|(at, table)| (table.clone(), format!("00000000-0000-4000-8000-{at:012x}")))
        .collect();
    // The server's own settings are one row, which a new database has already.
    let settings: String = sqlx::query_scalar(r#"SELECT "_id"::text FROM "GlobalConfig""#)
        .fetch_one(pool)
        .await?;
    ids.insert("GlobalConfig".to_string(), settings);
    let mut sql = String::from("SET LOCAL session_replication_role = replica;\n");
    for (table, columns) in &tables {
        let mut names = Vec::new();
        let mut values = Vec::new();
        for (_, name, sql_type, length) in columns {
            let named = find_table(table).and_then(|table| {
                table
                    .relations()
                    .iter()
                    .find(|relation| relation.join_column == Some(name.as_str()))
            });
            let value = match named.and_then(|relation| ids.get(relation.target_table)) {
                Some(id) => json!(id),
                None if name == "_id" => json!(ids.get(table)),
                None => a_value(table, name, sql_type, "old"),
            };
            let mut text = value.as_str().map_or(value.to_string(), str::to_string);
            if let Some(length) = length.and_then(|length| usize::try_from(length).ok()) {
                text = text.chars().take(length).collect();
            }
            names.push(format!("\"{name}\""));
            values.push(format!("'{}'::\"{sql_type}\"", text.replace('\'', "''")));
        }
        sql += &format!(
            "INSERT INTO \"{table}\" ({}) VALUES ({});\n",
            names.join(", "),
            values.join(", ")
        );
    }
    let mut transaction = pool.begin().await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(ids)
}

/// The list has its answers with one space between two words.
fn words_of(answer: &str) -> String {
    answer.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[tokio::test]
async fn what_can_never_work_is_refused_in_nodes_words() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let mut wrong = Vec::new();
    let mut lines = lines()?;
    for line in &mut lines {
        for value in line.beside.values_mut() {
            if let Some(record) = value["id of"].as_str() {
                *value = json!(world.id(record));
            }
        }
        for write in line.writes.split('+') {
            let mut written = PgRow::new();
            written.insert(
                line.field.to_string(),
                line.value.clone().unwrap_or(json!({ "leave": "out" })),
            );
            let answer = if write == "create" {
                let mut more = line.beside.clone();
                more.extend(written);
                world.create(line.record, more).await?
            } else {
                world.update(line.record, &line.beside, written).await?
            };
            if !words_of(&answer).starts_with(&words_of(line.answer)) {
                wrong.push(format!(
                    "{} {} = {:?}, {write}\n    is: {answer}\n    not: {}",
                    line.record,
                    line.field,
                    line.value.as_ref().map(Value::to_string),
                    line.answer
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} answers on {} lines are not the ones Node gave:\n{}",
        wrong.len(),
        lines.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// Every kind of rule there is, whoever checks what else is in it.
#[tokio::test]
async fn no_rule_is_saved_with_conditions_that_are_none() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let has = |table: &str, name: &str| {
        find_table(table).is_some_and(|table| {
            find_column(table, name).is_some() || find_relation(table, name).is_some()
        })
    };
    let rules: Vec<&str> = world
        .ids
        .keys()
        .map(String::as_str)
        .filter(|table| has(table, "criteria") && has(table, "emptiedLimits"))
        .collect();
    assert!(rules.len() >= 95, "{} kinds of rule", rules.len());
    // One of these is what a new rule does: a rule that does nothing is refused for that.
    let does = [
        ("labelsToAdd", json!([world.id("Label")])),
        ("ownerTeams", json!([world.id("Team")])),
        ("fixes", json!(true)),
        ("remindWhileScheduled", json!(true)),
    ];
    let mut wrong = Vec::new();
    for rule in rules {
        let mut new = PgRow::new();
        for (name, value) in &does {
            if has(rule, name) {
                new.insert((*name).to_string(), value.clone());
            }
        }
        for (criteria, refusal) in conditions_that_are_none() {
            let written = object(json!({ "criteria": criteria }));
            new.extend(written.clone());
            let answers = [
                ("create", world.create(rule, new.clone()).await?),
                (
                    "update",
                    world.update(rule, &PgRow::new(), written.clone()).await?,
                ),
            ];
            for (write, answer) in answers {
                if answer != refusal {
                    wrong.push(format!("{rule} {criteria}, {write}: {answer}"));
                }
            }
        }
        // Conditions that are some are the rule's to judge.
        let every = json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [] });
        let answer = world
            .update(rule, &PgRow::new(), object(json!({ "criteria": every })))
            .await?;
        if answer.starts_with("Rule criteria") {
            wrong.push(format!("{rule} with good conditions: {answer}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Whoever checks what else is in a record: no field with a list of choices is saved with a word
/// that is none of them, and a record that has one from before can still be changed (#20558).
#[tokio::test]
async fn no_field_is_saved_with_a_word_outside_its_list() -> TestResult {
    const WORD: &str = "Nobody's Word";
    let world = ou_testkit::or_skip!(World::new().await?);
    let root = InteractionProps::root();
    let (mut sent, mut by_its_list) = (0, 0);
    let mut wrong = Vec::new();
    for record in world.ids.keys() {
        let table = find_table(record).ok_or_else(|| format!("no table {record}"))?;
        for column in table.columns() {
            let Some(choice) = column.values_it_takes().first() else {
                continue;
            };
            let field = column.name;
            let written = object(json!({ (field): WORD }));
            let refusal = format!("\"{WORD}\" is not a value of {field}. Use ");
            let mut answers = Vec::new();
            if !column.create_permissions().is_empty() {
                answers.push(world.create(record, written.clone()).await?);
            }
            let is_updated = !column.update_permissions().is_empty();
            if is_updated {
                let before = PgRow::new();
                let changed = world.update(record, &before, written.clone()).await?;
                answers.push(changed);
            }
            sent += answers.len();
            by_its_list += (answers.iter())
                .filter(|answer| answer.starts_with(&refusal))
                .count();
            // A hook may write a word of its own over the one sent.
            let saved = world
                .svc
                .count_by(table, written.clone(), None, &root, true);
            let saved = saved.await?.count;
            if saved > 0 {
                wrong.push(format!("{record} {field}: {saved} saved, {answers:?}"));
            }
            if is_updated {
                world.give(record, written.clone()).await?;
                let again = world.update(record, &PgRow::new(), written).await?;
                if again.starts_with(&refusal) {
                    wrong.push(format!("{record} {field}, as it was: {again}"));
                }
                world
                    .give(record, object(json!({ (field): choice })))
                    .await?;
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(
        sent >= 300 && by_its_list * 4 > sent,
        "{sent} were sent, and {by_its_list} of them met their list"
    );
    Ok(())
}

/// The field that `answer` says may not be written.
fn refused_field(answer: &str) -> Option<&str> {
    let (_, named) = answer.split_once("olumn '")?;
    named.split_once('\'').map(|(field, _)| field)
}

/// What a record's hooks write themselves is not checked as if whoever saves the record had sent
/// it: a field that nobody may change would make each of their saves fail (#16944).
#[tokio::test]
async fn no_save_is_refused_for_a_field_it_does_not_send() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (mut sent, mut saved) = (0, 0);
    let mut wrong = Vec::new();
    for record in world.ids.keys() {
        let table = find_table(record).ok_or_else(|| format!("no table {record}"))?;
        let columns = table
            .columns()
            .iter()
            .filter(|column| !column.update_permissions().is_empty())
            .map(|column| {
                let names = table
                    .relations()
                    .iter()
                    .find(|relation| relation.join_column == Some(column.name));
                let value = match (names, column.sql_type) {
                    (Some(relation), _) => json!(world.id(relation.target_table)),
                    (None, "bool" | "boolean") => json!(true),
                    (None, sql_type) => a_value(record, column.name, sql_type, "new"),
                };
                (column.name, value)
            });
        let lists = table
            .relations()
            .iter()
            .filter(|list| list.join_table.is_some() && !list.update_permissions().is_empty())
            .map(|list| (list.property_name, json!([world.id(list.target_table)])));
        for (field, value) in columns.chain(lists) {
            let written = object(json!({ field: value }));
            let answer = world.update(record, &PgRow::new(), written).await?;
            sent += 1;
            saved += usize::from(answer == "saved");
            if refused_field(&answer).is_some_and(|refused| refused != field) {
                wrong.push(format!("{record} {field}: {answer}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(
        saved * 2 > sent,
        "only {saved} of {sent} saves went through"
    );
    Ok(())
}

/// What a project may send is divided inside it: neither its admins nor an ingestion key get more
/// than there is (#17538).
#[tokio::test]
async fn no_budget_inside_a_project_is_more_than_the_projects() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let given = object(json!({ "totalDailyIngestionBudgetInGB": 1000 }));
    let share = object(json!({ "projectLogsDailyIngestionBudgetInGB": 2000 }));
    let answer = world.update("Project", &given, share).await?;
    let refusal = "This project's daily logs budget (2,000 GB) is more than the project's total daily budget (1,000 GB).";
    assert!(answer.starts_with(refusal), "{answer}");

    let of_a_key = object(json!({ "logsDailyIngestionBudgetInGB": 2000 }));
    let answer = world.create("TelemetryIngestionKey", of_a_key).await?;
    let refusal = "This key's daily logs budget (2,000 GB) is more than the project's (1,000 GB).";
    assert!(answer.starts_with(refusal), "{answer}");
    Ok(())
}

/// A project is billed for the days its retention overrides set. Whatever plan it is on, it can
/// take away each one it still has; setting another, also a shorter one, needs the plan (#17989).
#[tokio::test]
async fn a_project_below_the_plan_can_take_its_retention_overrides_away() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let plans = BillingPlanGateRegistry::default();
    let root = InteractionProps::root_no_hooks();
    let mut owner = world.owner();
    owner.current_plan = Some(PlanType::Growth);
    let for_errors = |days: u32| json!({ "logs": { "bySeverity": { "Error": days } } });
    let overrides = [
        ("retainTelemetryDataForDays", json!(90), json!(30)),
        ("telemetryRetentionConfig", for_errors(90), for_errors(30)),
    ];
    let mut found = 0;
    let mut wrong = Vec::new();
    for record in world.ids.keys() {
        let table = find_table(record).ok_or_else(|| format!("no table {record}"))?;
        let id: Uuid = world.id(record).parse()?;
        for (field, set, fewer) in &overrides {
            if plans.get_column(record, field).is_none() {
                continue;
            }
            found += 1;
            let select = object(json!({ (*field): true }));
            world.give(record, object(json!({ (*field): set }))).await?;
            for (written, answered, left) in [
                (
                    fewer,
                    "PaymentRequired(\"This feature needs the Scale plan",
                    set,
                ),
                (&Value::Null, "saved", &Value::Null),
            ] {
                let query = object(json!({ "_id": world.id(record) }));
                let data = object(json!({ (*field): written }));
                let update = UpdateBy::new(query, data, owner.clone());
                let said = answer(world.svc.update_by(table, update).await);
                let stored = world
                    .svc
                    .find_one_by_id(table, id, Some(&select), &root)
                    .await?;
                let stored = stored.and_then(|row| row.get(*field).cloned());
                if !said.starts_with(answered) || stored.as_ref() != Some(left) {
                    wrong.push(format!(
                        "{record} {field} = {written}: {said}; has {stored:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(found >= 35, "only {found} overrides");
    Ok(())
}

/// A project's lists of states, statuses and priorities keep one entry of each built-in kind,
/// whoever changes them, and what is stored can be sent back (#20584). Only of the monitor
/// statuses there can be several: the mark of each of them is read.
#[tokio::test]
async fn a_list_keeps_one_entry_of_each_built_in_kind() -> TestResult {
    const OWN: &str = "old name";
    const SAVED: &str = "saved";
    let world = ou_testkit::or_skip!(World::new().await?);
    let lists = STATE_LISTS.iter().filter(|list| !list.built_ins.is_empty());
    let mut kinds = 0;
    let mut wrong = Vec::new();
    for list in lists {
        world.add_built_in_entries(list).await?;
        for (order, kind) in (2..).zip(list.built_ins) {
            kinds += 1;
            let (record, flag, role) = (list.table, kind.flag, kind.role);
            let held = format!("\"{role}\" is the {role} of this project, and ");
            let last = format!(
                "{held}{} need one. It can be renamed, but it stays the {role}.",
                list.subject_plural
            );
            let second =
                format!("{held}a project has only one. Rename that one instead of adding another.");
            let (last, second) = match record {
                "MonitorStatus" => (last.as_str(), SAVED),
                _ => (last.as_str(), second.as_str()),
            };
            let another = format!("another {role}");
            let mark = |has_it: Value| object(json!({ (flag): has_it }));
            let entry = |name: &str| {
                let place = list.order_column;
                object(json!({ "name": name, "color": "#00ff00", (place): order, (flag): true }))
            };

            let mut answers = Vec::new();
            for (name, written, expected) in [
                (role, mark(json!(false)), last),
                (role, mark(Value::Null), last),
                (role, entry(role), SAVED),
                (OWN, mark(json!(true)), second),
            ] {
                let answer = world.update_called(record, name, written).await?;
                answers.push((answer, expected));
            }
            answers.push((world.create(record, entry(&another)).await?, second));

            // Two of a kind, as a project can have from before: both can be changed, and one can
            // lose its mark.
            let no_mark = || mark(json!(false));
            world.give(record, entry(OWN)).await?;
            world.update_called(record, &another, no_mark()).await?;
            for (name, written, expected) in [
                (role, entry(role), SAVED),
                (OWN, entry(OWN), SAVED),
                (OWN, no_mark(), SAVED),
                (role, no_mark(), last),
            ] {
                let answer = world.update_called(record, name, written).await?;
                answers.push((answer, expected));
            }
            for (at, (answer, expected)) in (1..).zip(answers) {
                if answer != expected {
                    wrong.push(format!("{record} {flag}, write {at}: {answer}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(kinds, 24);
    Ok(())
}

/// Every kind of OpenID Connect provider is saved only with scopes that name `openid`, without
/// which it signs nobody in (#20585). Scopes left out are the usual ones, and a provider that has
/// others from before can still be changed.
#[tokio::test]
async fn no_openid_connect_provider_is_saved_without_openid() -> TestResult {
    const REFUSED: &str = "The scopes must include openid: without it, an OpenID Connect provider signs nobody in. Separate them with spaces, for example \"openid email profile\".";
    const SAVED: &str = "saved";
    const LEFT_OUT: &str = "Scopes left out";
    let world = ou_testkit::or_skip!(World::new().await?);
    let root = InteractionProps::root();
    let mut kinds = Vec::new();
    let mut wrong = Vec::new();
    for kind in world.ids.keys() {
        let table = find_table(kind).ok_or_else(|| format!("no table {kind}"))?;
        if find_column(table, "emailClaimName").is_none() {
            continue;
        }
        kinds.push(kind.as_str());
        // The server's own are no project's to save.
        let by = match find_column(table, "projectId") {
            Some(_) => world.owner(),
            None => root.clone(),
        };
        let provider = |name: &str, scopes: Value| {
            object(json!({
                "name": name,
                "issuerURL": "https://idp.example.com",
                "clientId": "client",
                "clientSecret": "secret",
                "scopes": scopes,
            }))
        };

        let mut answers = Vec::new();
        for (scopes, expected) in [
            ("email profile", REFUSED),
            ("OpenID email", REFUSED),
            ("email openid", SAVED),
            ("", SAVED),
        ] {
            let new = provider(&format!("Asks for {scopes}"), json!(scopes));
            answers.push((world.create_as(&by, kind, new).await?, expected));
            let written = object(json!({ "scopes": scopes }));
            let updated = world.update_as(by.clone(), kind, written).await?;
            answers.push((updated, expected));
        }
        let new = provider(LEFT_OUT, json!({ "leave": "out" }));
        answers.push((world.create_as(&by, kind, new).await?, SAVED));
        let from_before = object(json!({ "scopes": "email profile" }));
        world.give(kind, from_before).await?;
        let renamed = object(json!({ "name": "Renamed" }));
        answers.push((world.update_as(by, kind, renamed).await?, SAVED));
        for (at, (answer, expected)) in (1..).zip(answers) {
            if answer != expected {
                wrong.push(format!("{kind}, write {at}: {answer}"));
            }
        }
        let usual = object(json!({ "name": LEFT_OUT, "scopes": "openid email profile" }));
        let kept = world.svc.count_by(table, usual, None, &root, true).await?;
        if kept.count != 1 {
            wrong.push(format!("{kind}: {} have the usual scopes", kept.count));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(
        kinds,
        [
            "DashboardOIDC",
            "FormOIDC",
            "GlobalOIDC",
            "ProjectOIDC",
            "StatusPageOIDC"
        ]
    );
    Ok(())
}

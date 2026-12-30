//! A list says who created each of its records, in an order and by a filter of it (#22020): what the
//! Dashboard's shared table asks for its "Created By" column (`RecordCreatorColumns.tsx`), its sort
//! and its filter (`CreatedByFilter.ts`), and for the people that filter offers
//! (`RecordCreatorsAPI.ts`). Whoever may read the records is answered, and nobody is told a name
//! they may not read - over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::{
    DbError, FindBy, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const ADA: &str = "22222222-2222-4222-8222-222222222221";
const GRACE: &str = "22222222-2222-4222-8222-222222222222";
/// Has left the project: no membership names them any more.
const KATHERINE: &str = "22222222-2222-4222-8222-222222222223";
/// Left it too, and is invited back, which they have not answered yet.
const INVITED: &str = "22222222-2222-4222-8222-222222222224";
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
const KEY: &str = "44444444-4444-4444-8444-444444444444";
const WORKFLOW: &str = "55555555-5555-4555-8555-555555555555";
const CONNECTION: &str = "66666666-6666-4666-8666-666666666666";
const OPERATIONAL: &str = "77777777-7777-4777-8777-777777777777";

/// A monitor, and who and what created it: their kind, its ID and the person.
type Created = (
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

const MONITORS: [Created; 9] = [
    ("checkout", Some("User"), None, Some(ADA)),
    ("website", Some("User"), None, Some(GRACE)),
    ("webhook", Some("User"), None, Some(KATHERINE)),
    ("ledger", Some("User"), None, Some(INVITED)),
    ("queue", Some("McpClient"), Some(CONNECTION), Some(ADA)),
    ("database", Some("ApiKey"), Some(KEY), None),
    ("status", Some("Workflow"), Some(WORKFLOW), None),
    ("host", Some("System"), None, None),
    // From before it was kept.
    ("legacy", None, None, None),
];

/// What a list is asked for: its columns, its filter and its order.
type Request<'a> = (Value, Value, &'a [(&'a str, Value)]);

fn quoted(value: Option<&str>) -> String {
    value.map_or("NULL".to_string(), |value| format!("'{value}'"))
}

async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut statements = vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'Engineering', 'engineering')"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{OPERATIONAL}', 1, '{PROJECT}', 'Operational', 'operational', '#16a34a', 1)"),
        format!("INSERT INTO \"AIAgent\" (_id, version, \"projectId\", name, slug, key, \"aiAgentVersion\", \"isGlobalAIAgent\", \"isDefault\", \"createdByUserId\", \"createdByActorType\") VALUES (gen_random_uuid(), 1, '{PROJECT}', 'agent', 'agent', 'k', '1.0.0', false, false, '{ADA}', 'User')"),
    ];
    let people = [
        (ADA, "Ada Lovelace", "ada@example.com", Some(true)),
        (GRACE, "Grace Hopper", "grace@example.com", Some(true)),
        (
            KATHERINE,
            "Katherine Johnson",
            "katherine@example.com",
            None,
        ),
        (INVITED, "Hedy Lamarr", "hedy@example.com", Some(false)),
    ];
    for (id, name, email, accepted) in people {
        // A person is written before the records that name them.
        statements.insert(
            0,
            format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{id}', 1, '{name}', '{email}', '{id}')"),
        );
        if let Some(accepted) = accepted {
            statements.push(format!("INSERT INTO \"TeamMember\" (_id, version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{TEAM}', '{id}', {accepted})"));
        }
    }
    for (name, kind, actor, person) in MONITORS {
        let (kind, actor, person) = (quoted(kind), quoted(actor), quoted(person));
        statements.push(format!("INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\", \"createdByActorType\", \"createdByActorId\", \"createdByUserId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{name}', '{name}', 'Manual', '{OPERATIONAL}', {kind}, {actor}, {person})"));
    }
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A member of the project who holds these.
fn reader(permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(GRACE, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .copied()
                .map(UserPermission::allow)
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// What the Created By column reads of a record.
fn creator_columns() -> Value {
    json!({
        "_id": true,
        "name": true,
        "createdByUser": { "_id": true, "name": true, "email": true, "profilePictureId": true },
        "createdByActorType": true,
        "createdByActorId": true,
        "createdAt": true,
    })
}

struct Lists {
    service: PgService,
    monitors: &'static PgTableDescriptor,
    agents: &'static PgTableDescriptor,
}

impl Lists {
    fn over(pool: PgPool) -> TestResult<Self> {
        Ok(Self {
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(pool, None)),
                PgServiceConfig::default(),
            ),
            monitors: find_pg_table("Monitor").ok_or("no monitors")?,
            agents: find_pg_table("AIAgent").ok_or("no agents")?,
        })
    }

    /// What a list answers `props` who asks for `query`, in the order of `sort`'s keys.
    async fn read(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
        select: Value,
        query: Value,
        sort: &[(&str, Value)],
    ) -> Result<Vec<Map<String, Value>>, DbError> {
        let mut query = object(query);
        query.insert("projectId".to_string(), json!(PROJECT));
        let mut find = FindBy::new(query, props.clone());
        find.select = Some(object(select));
        if !sort.is_empty() {
            find.sort_keys = Some(sort.iter().map(|(key, _)| (*key).to_string()).collect());
            find.sort = Some(
                sort.iter()
                    .map(|(key, order)| ((*key).to_string(), order.clone()))
                    .collect(),
            );
        }
        Ok(self.service.find_with(table, find).await?.rows)
    }

    /// The names of the monitors a Viewer finds by `query`, which the count agrees with.
    async fn found(&self, query: Value) -> TestResult<Vec<String>> {
        let viewer = reader(&["Viewer"]);
        let rows = self
            .read(
                self.monitors,
                &viewer,
                creator_columns(),
                query.clone(),
                &[],
            )
            .await?;
        let mut counted = object(query.clone());
        counted.insert("projectId".to_string(), json!(PROJECT));
        let count = self
            .service
            .count_by(self.monitors, counted, None, &viewer, false)
            .await?;
        assert_eq!(count.count, rows.len() as u64, "{query}");
        let mut names = names_of(&rows);
        names.sort();
        Ok(names)
    }

    /// The people the filter's picker finds by `of`, the ones it has already left out.
    async fn creators(&self, of: Value, but: Value) -> TestResult<Vec<String>> {
        let rows = self
            .read(
                self.monitors,
                &reader(&["Viewer"]),
                json!({ "_id": true, "createdByUser": { "_id": true, "name": true, "email": true } }),
                json!({
                    "createdByUser": of,
                    "createdByUserId": { "_type": "IncludesNoneOrNull", "value": but },
                }),
                &[],
            )
            .await?;
        Ok(rows
            .iter()
            .filter_map(person_of)
            .map(str::to_string)
            .collect())
    }
}

fn names_of(rows: &[Map<String, Value>]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// The person a row says created it, by name.
fn person_of(row: &Map<String, Value>) -> Option<&str> {
    row.get("createdByUser")?.get("name")?.as_str()
}

#[tokio::test]
async fn whoever_may_read_a_record_reads_who_created_it_and_when() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let lists = Lists::over(pool)?;
    let rows = lists
        .read(
            lists.monitors,
            &reader(&["Viewer"]),
            creator_columns(),
            json!({}),
            &[],
        )
        .await?;
    assert_eq!(rows.len(), MONITORS.len());
    for (name, kind, actor, _) in MONITORS {
        let row = rows
            .iter()
            .find(|row| row.get("name") == Some(&json!(name)))
            .ok_or(name)?;
        let person = match name {
            "checkout" | "queue" => Some("Ada Lovelace"),
            "website" => Some("Grace Hopper"),
            "webhook" => Some("Katherine Johnson"),
            // Their profile is theirs until they accept.
            _ => None,
        };
        assert_eq!(person_of(row), person, "{name}");
        assert_eq!(
            row.get("createdByActorType").and_then(Value::as_str),
            kind,
            "{name}"
        );
        assert_eq!(
            row.get("createdByActorId").and_then(Value::as_str),
            actor,
            "{name}"
        );
        assert!(
            row.get("createdAt").is_some_and(|at| !at.is_null()),
            "{name}"
        );
    }
    Ok(())
}

/// The people by name, first or last to first, and then what is no person, a kind at a time.
#[tokio::test]
async fn a_list_in_the_order_of_its_creators() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let lists = Lists::over(pool)?;
    let viewer = reader(&["Viewer"]);
    // Whoever has not accepted is shown by no name, so they are not among the people.
    let but_the_invited =
        json!({ "createdByUserId": { "_type": "IncludesNoneOrNull", "value": [INVITED] } });
    let no_person = ["database", "host", "status", "legacy"];
    for (by_name, people) in [
        (json!("ASC"), ["queue", "checkout", "website", "webhook"]),
        (
            json!({ "direction": "DESC", "nulls": "LAST" }),
            ["webhook", "website", "queue", "checkout"],
        ),
    ] {
        let sort = [
            ("createdByUser", json!({ "name": by_name })),
            ("createdByActorType", json!("ASC")),
        ];
        let rows = lists
            .read(
                lists.monitors,
                &viewer,
                creator_columns(),
                but_the_invited.clone(),
                &sort,
            )
            .await?;
        assert_eq!(names_of(&rows), [people, no_person].concat(), "{sort:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_filter_of_who_created_it_finds_theirs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let lists = Lists::over(pool)?;
    let any_of = |values: Value| json!({ "_type": "Includes", "value": values });
    let none_of = |values: Value| json!({ "_type": "IncludesNoneOrNull", "value": values });
    for (query, names) in [
        // Someone who left is still found by what they made.
        (
            json!({ "createdByUserId": any_of(json!([ADA, KATHERINE])) }),
            vec!["checkout", "queue", "webhook"],
        ),
        (
            json!({ "createdByActorType": any_of(json!(["ApiKey", "Workflow"])) }),
            vec!["database", "status"],
        ),
        // A person or a kind.
        (
            json!({ "filterGroups": {
                "_type": "FilterGroups",
                "match": "AnyOf",
                "groups": [
                    { "createdByUserId": any_of(json!([GRACE])) },
                    { "createdByActorType": any_of(json!(["System"])) },
                ],
            } }),
            vec!["host", "website"],
        ),
        // Neither: what nobody recorded is among them.
        (
            json!({
                "createdByUserId": none_of(json!([ADA])),
                "createdByActorType": none_of(json!(["ApiKey"])),
            }),
            vec!["host", "ledger", "legacy", "status", "webhook", "website"],
        ),
    ] {
        assert_eq!(lists.found(query.clone()).await?, names, "{query}");
    }
    Ok(())
}

/// The filter's picker finds a creator by name or email on the records that name them, and never one
/// whose name the list does not show.
#[tokio::test]
async fn a_creator_is_found_by_name_unless_the_list_does_not_show_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let lists = Lists::over(pool)?;
    let named = |text: &str| json!({ "name": { "_type": "Search", "value": text } });
    let mailed = |text: &str| json!({ "email": { "_type": "Search", "value": text } });

    assert_eq!(
        lists.creators(named("KATH"), json!([ADA])).await?,
        ["Katherine Johnson"]
    );
    assert_eq!(
        lists.creators(mailed("katherine@"), json!([ADA])).await?,
        ["Katherine Johnson"]
    );
    // The members the picker has already are left out.
    assert!(lists.creators(named("ada"), json!([ADA])).await?.is_empty());
    // Nor is anybody found by a name that is not shown.
    assert!(lists
        .creators(named("hedy"), json!([ADA]))
        .await?
        .is_empty());
    Ok(())
}

/// Who created an AI agent is its project's owner's to read. A Viewer reads the agents, and is
/// refused who created them however they ask: as a column, as an order, as a filter.
#[tokio::test]
async fn a_reader_who_may_not_read_the_creator_learns_it_no_other_way() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let lists = Lists::over(pool)?;
    let owner = reader(&["ProjectOwner"]);
    let viewer = reader(&["Viewer"]);
    let name = json!({ "name": true });
    let agents = lists
        .read(lists.agents, &viewer, name.clone(), json!({}), &[])
        .await?;
    assert_eq!(names_of(&agents), ["agent"]);

    let by_ada = json!({ "_type": "Includes", "value": [ADA] });
    let by_people = json!({ "_type": "Includes", "value": ["User"] });
    let groups = json!({ "_type": "FilterGroups", "match": "AnyOf", "groups": [
        { "createdByUserId": by_ada },
        { "createdByActorType": by_people },
    ] });
    let by_name = [("createdByUser", json!({ "name": "ASC" }))];
    let by_kind = [("createdByActorType", json!("ASC"))];
    let requests: [Request<'_>; 7] = [
        (creator_columns(), json!({}), &[]),
        (name.clone(), json!({ "createdByUserId": by_ada }), &[]),
        (
            name.clone(),
            json!({ "createdByActorType": by_people }),
            &[],
        ),
        (name.clone(), json!({ "filterGroups": groups }), &[]),
        (
            name.clone(),
            json!({ "createdByUser": { "name": { "_type": "Search", "value": "ada" } } }),
            &[],
        ),
        (name.clone(), json!({}), &by_name),
        (name.clone(), json!({}), &by_kind),
    ];
    for (select, query, sort) in requests {
        let asked = format!("{select} {query} {sort:?}");
        let refused = lists
            .read(lists.agents, &viewer, select.clone(), query.clone(), sort)
            .await;
        assert!(
            matches!(refused, Err(DbError::NotAuthorized(_))),
            "{asked}: {refused:?}"
        );
        let answered = lists
            .read(lists.agents, &owner, select, query, sort)
            .await?;
        assert_eq!(names_of(&answered), ["agent"], "{asked}");
    }
    Ok(())
}

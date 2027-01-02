//! The values of a filter as Node reads them, over a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a list is any
//! of its values, an address is compared as it is stored, and a search looks for what was meant.

use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
const FIRST: Uuid = Uuid::from_u128(0xa1111111_1111_4111_8111_111111111111);
const SECOND: Uuid = Uuid::from_u128(0xa2222222_2222_4222_8222_222222222222);
const THIRD: Uuid = Uuid::from_u128(0xa3333333_3333_4333_8333_333333333333);

struct Database {
    pool: PgPool,
    service: PgService,
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

impl Database {
    fn over(pool: PgPool) -> Self {
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        Self {
            service: PgService::new(executor, PgServiceConfig::default()),
            pool,
        }
    }

    /// Stores a record of `kind` with the fields named and what the database asks for.
    async fn store(&self, kind: &str, id: Uuid, fields: Value) -> TestResult {
        let table = find_pg_table(kind).ok_or_else(|| format!("no {kind}"))?;
        let mut record = any_record(table, id, PROJECT, |column| !column.nullable);
        record.extend(row(fields));
        Ok(store_record(&self.pool, kind, &record).await?)
    }

    /// The records of `kind` that `filter` finds, which the count agrees with.
    async fn found(&self, kind: &str, filter: &Value) -> TestResult<Vec<Uuid>> {
        let table = find_pg_table(kind).ok_or_else(|| format!("no {kind}"))?;
        let root = InteractionProps::root();
        let found = self
            .service
            .find_by(table, row(filter.clone()), None, None, 0, 10, &root, false)
            .await
            .map_err(|error| format!("{filter}: {error}"))?;
        let mut ids = found
            .rows
            .iter()
            .filter_map(|row| row["_id"].as_str())
            .map(Uuid::parse_str)
            .collect::<Result<Vec<_>, _>>()?;
        ids.sort();
        let counted = self
            .service
            .count_by(table, row(filter.clone()), None, &root, false)
            .await?;
        assert_eq!(counted.count, ids.len() as u64, "{filter}");
        Ok(ids)
    }
}

#[tokio::test]
async fn a_list_as_a_value_is_any_of_its_values() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let database = Database::over(pool);
    let day = |day: u8| format!("2026-12-0{day}T10:00:00.000Z");
    for (at, id) in [FIRST, SECOND, THIRD].into_iter().enumerate() {
        let number = at as u8 + 1;
        let state = json!({
            "name": format!("State {number}"),
            "order": number,
            "isResolvedState": number == 3,
            "createdAt": day(number),
        });
        database.store("IncidentState", id, state).await?;
        // Each incident is in the state of its own ID.
        database
            .store("Incident", id, json!({ "title": format!("In {number}") }))
            .await?;
    }
    for (field, values) in [
        ("_id", json!([FIRST, SECOND])),
        ("name", json!(["State 1", "State 2", "No such state"])),
        ("order", json!([1, 2])),
        ("order", json!(["1", 2])),
        ("isResolvedState", json!([false])),
        ("createdAt", json!([day(1), day(2)])),
        (
            "createdAt",
            json!([{ "_type": "DateTime", "value": day(1) }, day(2)]),
        ),
    ] {
        let filter = json!({ field: values });
        assert_eq!(
            database.found("IncidentState", &filter).await?,
            [FIRST, SECOND],
            "{filter}"
        );
        let through = json!({ "currentIncidentState": filter });
        assert_eq!(
            database.found("Incident", &through).await?,
            [FIRST, SECOND],
            "{through}"
        );
        let none = json!({ field: [] });
        assert!(database.found("IncidentState", &none).await?.is_empty());
        let through = json!({ "currentIncidentState": none });
        assert!(database.found("Incident", &through).await?.is_empty());
    }
    // The records themselves, by the name of the relation as by its ID.
    for field in ["currentIncidentState", "currentIncidentStateId"] {
        let filter = json!({ field: [SECOND, THIRD] });
        assert_eq!(
            database.found("Incident", &filter).await?,
            [SECOND, THIRD],
            "{filter}"
        );
    }
    Ok(())
}

/// A column holds one value, so it is each of a list's only when they are all that one.
#[tokio::test]
async fn a_value_is_each_of_a_list_only_when_they_are_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let database = Database::over(pool);
    let day = |day: u8| format!("2026-12-0{day}T10:00:00.000Z");
    for (at, id) in [FIRST, SECOND, THIRD].into_iter().enumerate() {
        let number = at as u8 + 1;
        let state = json!({
            "name": format!("State {number}"),
            "order": number,
            "isResolvedState": number == 3,
            "createdAt": day(number),
            "description": (number < 3).then_some("Shown"),
        });
        database.store("IncidentState", id, state).await?;
    }
    let everyone = vec![FIRST, SECOND, THIRD];
    for (field, values, found) in [
        ("name", json!(["State 1"]), vec![FIRST]),
        ("name", json!(["State 1", "State 1"]), vec![FIRST]),
        ("name", json!(["State 1", "State 2"]), vec![]),
        ("name", json!([]), everyone.clone()),
        (
            "_id",
            json!([FIRST, FIRST.to_string().to_uppercase()]),
            vec![FIRST],
        ),
        ("_id", json!([FIRST, SECOND]), vec![]),
        ("order", json!([2, "2"]), vec![SECOND]),
        ("order", json!([1, 2]), vec![]),
        (
            "isResolvedState",
            json!([false, false]),
            vec![FIRST, SECOND],
        ),
        ("isResolvedState", json!([false, true]), vec![]),
        (
            "createdAt",
            json!([day(3), "2026-12-03T11:00:00+01:00"]),
            vec![THIRD],
        ),
        ("createdAt", json!([day(1), day(3)]), vec![]),
        // One that holds nothing is none of them.
        (
            "description",
            json!(["Shown", "Shown"]),
            vec![FIRST, SECOND],
        ),
    ] {
        let filter = json!({ field: { "_type": "IncludesAll", "value": values } });
        assert_eq!(
            database.found("IncidentState", &filter).await?,
            found,
            "{filter}"
        );
        // And those left out are the others, one that holds nothing among them.
        let others: Vec<Uuid> = everyone
            .iter()
            .copied()
            .filter(|id| !found.contains(id))
            .collect();
        let none_of = json!({ "filterGroups": {
            "_type": "FilterGroups", "match": "NoneOf", "groups": [filter]
        } });
        assert_eq!(
            database.found("IncidentState", &none_of).await?,
            others,
            "{none_of}"
        );
    }
    // However long the list.
    let many: Vec<String> = (0..20_000).map(|at| format!("State {at}")).collect();
    let filter = json!({ "name": { "_type": "IncludesAll", "value": many } });
    assert!(database.found("IncidentState", &filter).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_address_is_found_as_it_was_typed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let database = Database::over(pool);
    let subscriber = json!({
        "subscriberEmail": "some.one@example.com",
        "subscriberPhone": "+14155550100",
    });
    database
        .store("StatusPageSubscriber", FIRST, subscriber)
        .await?;
    let another = json!({ "subscriberEmail": "another@example.com" });
    database
        .store("StatusPageSubscriber", SECOND, another)
        .await?;
    let person = json!({ "email": "private.one@example.com" });
    database
        .store("StatusPagePrivateUser", FIRST, person)
        .await?;
    database
        .store("User", FIRST, json!({ "email": "name@example.com" }))
        .await?;
    // A member's user has the ID of the member.
    database
        .store(
            "TeamMember",
            FIRST,
            json!({ "hasAcceptedInvitation": true }),
        )
        .await?;

    let typed = "  Some.One@Example.com ";
    for (filter, found) in [
        (json!(typed), vec![FIRST]),
        (json!({ "_type": "Email", "value": typed }), vec![FIRST]),
        (json!({ "_type": "EqualTo", "value": typed }), vec![FIRST]),
        (json!({ "_type": "NotEqual", "value": typed }), vec![SECOND]),
        (
            json!({ "_type": "Includes", "value": [typed, "ANOTHER@example.com"] }),
            vec![FIRST, SECOND],
        ),
        (
            json!({ "_type": "IncludesNone", "value": [{ "_type": "Email", "value": typed }] }),
            vec![SECOND],
        ),
        (json!([typed]), vec![FIRST]),
        // No address, which is in no record.
        (json!("Some.One"), Vec::new()),
        // A part of one.
        (
            json!({ "_type": "Search", "value": "Some.One" }),
            vec![FIRST],
        ),
    ] {
        let filter = json!({ "subscriberEmail": filter });
        assert_eq!(
            database.found("StatusPageSubscriber", &filter).await?,
            found,
            "{filter}"
        );
    }
    for (kind, filter) in [
        (
            "StatusPageSubscriber",
            json!({ "subscriberPhone": " +1 (415) 555.0100" }),
        ),
        (
            "StatusPagePrivateUser",
            json!({ "email": "Private.One@Example.com" }),
        ),
        (
            "TeamMember",
            json!({ "user": { "email": "NAME@EXAMPLE.COM" } }),
        ),
    ] {
        assert_eq!(database.found(kind, &filter).await?, [FIRST], "{filter}");
    }
    Ok(())
}

#[tokio::test]
async fn insights_are_found_by_the_one_that_their_evidence_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let database = Database::over(pool);
    for (id, evidence) in [
        (
            FIRST,
            json!({ "exception": { "exceptionType": "TypeError" } }),
        ),
        (SECOND, json!({ "log": {}, "relatedTo": FIRST })),
        (THIRD, json!({ "trace": {}, "relatedTo": SECOND })),
    ] {
        let insight = json!({ "title": "An insight", "evidence": evidence });
        database.store("AIInsight", id, insight).await?;
    }
    let any_of = |ids: Value| json!({ "_type": "Includes", "value": ids });
    for (related_to, found) in [
        (json!(FIRST), vec![SECOND]),
        (json!(THIRD), vec![]),
        (any_of(json!([FIRST, THIRD])), vec![SECOND]),
        (any_of(json!([FIRST, SECOND])), vec![SECOND, THIRD]),
    ] {
        let filter = json!({ "evidence": { "relatedTo": related_to } });
        assert_eq!(database.found("AIInsight", &filter).await?, found);
    }
    Ok(())
}

#[tokio::test]
async fn a_search_finds_a_number_and_a_text_that_was_pasted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let database = Database::over(pool);
    for (id, name) in [(FIRST, "web-1"), (SECOND, "Order 104822")] {
        let incident = json!({ "title": name, "customFields": { "Host": name } });
        database.store("Incident", id, incident).await?;
    }
    for (search, found) in [
        (json!({ "_type": "Search", "value": 104822 }), SECOND),
        (json!({ "_type": "Search", "value": "web-1 " }), FIRST),
        (json!({ "_type": "NotContains", "value": 104822 }), FIRST),
        (json!({ "_type": "StartsWith", "value": "\tweb" }), FIRST),
        (json!({ "_type": "EndsWith", "value": 822 }), SECOND),
        (json!({ "_type": "Wildcard", "value": " web-* " }), FIRST),
        (
            json!({ "_type": "NotWildcard", "value": ["web-* "] }),
            SECOND,
        ),
    ] {
        for filter in [
            json!({ "title": search }),
            json!({ "customFields": { "Host": search } }),
        ] {
            assert_eq!(
                database.found("Incident", &filter).await?,
                [found],
                "{filter}"
            );
        }
    }
    let anywhere = json!({
        "_type": "MultiSearch", "value": 104822, "fields": ["title", "description"]
    });
    let anywhere = json!({ "_search": anywhere });
    assert_eq!(database.found("Incident", &anywhere).await?, [SECOND]);
    Ok(())
}

/// A search of the cloud resources looks at the addresses each answers on, which are a list, as it
/// looks at their names: for a whole one, and for a part of one (#16313).
#[tokio::test]
async fn a_cloud_resource_is_found_by_an_address_it_answers_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let database = Database::over(pool);
    for (id, name, endpoints) in [
        (
            FIRST,
            "web-ip",
            json!(["203.0.113.10", "web.westeurope.example.com"]),
        ),
        (SECOND, "orders-db", json!(["2001:db8::10", "10.0.1.23"])),
        (THIRD, "orders-queue", Value::Null),
    ] {
        let resource =
            json!({ "name": name, "resourceIdentifier": name, "cloudEndpoints": endpoints });
        database.store("CloudResource", id, resource).await?;
    }
    for (text, found) in [
        ("203.0.113.10", vec![FIRST]),
        ("WestEurope", vec![FIRST]),
        ("10.0.1.", vec![SECOND]),
        ("2001:DB8::", vec![SECOND]),
        ("10", vec![FIRST, SECOND]),
        ("orders", vec![SECOND, THIRD]),
        ("198.51.100.1", vec![]),
    ] {
        let search = json!({
            "_type": "MultiSearch", "value": text,
            "fields": ["name", "description", "cloudEndpoints"],
        });
        let filter = json!({ "_multiFieldSearch": search });
        assert_eq!(database.found("CloudResource", &filter).await?, found);
    }
    Ok(())
}

/// Regression test for `#21700`:
/// 1) Writing a whole number outside a 32-bit integer column's range returns `DbError::BadData`
///    naming the field instead of PostgreSQL 500 `integer out of range`, while filtering by that
///    number still returns 200 with no rows.
/// 2) A self-numbering list whose last entry already holds `i32::MAX` (`2,147,483,647`) still
///    accepts new entries without an explicit order value.
#[tokio::test]
async fn integer_range_writes_name_the_field_and_max_list_order_appends_cleanly() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let database = Database::over(pool);
    database
        .store(
            "Project",
            PROJECT,
            json!({ "name": "Bounds", "slug": "bounds" }),
        )
        .await?;

    let severity = find_pg_table("IncidentSeverity").ok_or("IncidentSeverity")?;
    let root = InteractionProps::root();

    // Writing 3,000,000,000 (or -3,000,000,000) to 16-bit `smallint` `order` returns 400 naming `order`.
    let mut too_big = any_record(severity, FIRST, PROJECT, |c| !c.nullable);
    too_big.insert("name".to_string(), json!("Huge"));
    too_big.insert("order".to_string(), json!(3_000_000_000_i64));
    let err = database
        .service
        .create_with(severity, ou_db_pg::CreateBy::new(too_big, root.clone()))
        .await
        .err()
        .ok_or("expected BadData for order > i16::MAX")?;
    assert_eq!(
        err,
        ou_db_pg::DbError::BadData("order is too large a number, at most 32,767.".to_string())
    );

    let mut too_small = any_record(severity, FIRST, PROJECT, |c| !c.nullable);
    too_small.insert("name".to_string(), json!("Tiny"));
    too_small.insert("order".to_string(), json!(-3_000_000_000_i64));
    let err = database
        .service
        .create_with(severity, ou_db_pg::CreateBy::new(too_small, root.clone()))
        .await
        .err()
        .ok_or("expected BadData for order < i16::MIN")?;
    assert_eq!(
        err,
        ou_db_pg::DbError::BadData("order is too small a number, at least -32,768.".to_string())
    );

    // Reading (filtering) with 3,000,000,000 still succeeds with 0 rows.
    assert!(database
        .found("IncidentSeverity", &json!({ "order": 3_000_000_000_i64 }))
        .await?
        .is_empty());

    // Writing 3,000,000,000 (or -3,000,000,000) to 32-bit `integer` `sortOrder` returns 400
    // naming `sortOrder`, and a self-numbering list whose last entry already holds i32::MAX still
    // accepts a new entry without sortOrder cleanly instead of overflowing to 500.
    let drop_filter = find_pg_table("LogDropFilter").ok_or("LogDropFilter")?;
    let mut sort_too_big = any_record(drop_filter, FIRST, PROJECT, |c| !c.nullable);
    sort_too_big.insert("name".to_string(), json!("Huge sort"));
    sort_too_big.insert("sortOrder".to_string(), json!(3_000_000_000_i64));
    let err = database
        .service
        .create_with(
            drop_filter,
            ou_db_pg::CreateBy::new(sort_too_big, root.clone()),
        )
        .await
        .err()
        .ok_or("expected BadData for sortOrder > i32::MAX")?;
    assert_eq!(
        err,
        ou_db_pg::DbError::BadData(
            "sortOrder is too large a number, at most 2,147,483,647.".to_string()
        )
    );

    let mut sort_too_small = any_record(drop_filter, FIRST, PROJECT, |c| !c.nullable);
    sort_too_small.insert("name".to_string(), json!("Tiny sort"));
    sort_too_small.insert("sortOrder".to_string(), json!(-3_000_000_000_i64));
    let err = database
        .service
        .create_with(
            drop_filter,
            ou_db_pg::CreateBy::new(sort_too_small, root.clone()),
        )
        .await
        .err()
        .ok_or("expected BadData for sortOrder < i32::MIN")?;
    assert_eq!(
        err,
        ou_db_pg::DbError::BadData(
            "sortOrder is too small a number, at least -2,147,483,648.".to_string()
        )
    );
    let mut first_rule = any_record(drop_filter, FIRST, PROJECT, |c| !c.nullable);
    first_rule.insert("name".to_string(), json!("Always last"));
    first_rule.insert("sortOrder".to_string(), json!(i32::MAX));
    let created_first = database
        .service
        .create_with(
            drop_filter,
            ou_db_pg::CreateBy::new(first_rule, root.clone()),
        )
        .await?;
    assert_eq!(
        created_first.record.get("sortOrder"),
        Some(&json!(i32::MAX))
    );

    let mut second_rule = any_record(drop_filter, SECOND, PROJECT, |c| !c.nullable);
    second_rule.insert("name".to_string(), json!("Added after max"));
    second_rule.remove("sortOrder");
    let created_second = database
        .service
        .create_with(drop_filter, ou_db_pg::CreateBy::new(second_rule, root))
        .await?;
    assert_eq!(
        created_second.record.get("sortOrder"),
        Some(&json!(i32::MAX))
    );
    Ok(())
}

/// The most memory that the one connection of `pool` has taken of PostgreSQL's, in kB.
async fn most_memory(pool: &PgPool) -> TestResult<i64> {
    let taken = r"SELECT substring(pg_read_file('/proc/' || pg_backend_pid() || '/status')
                       FROM 'VmHWM:\s+(\d+)')::bigint";
    Ok(sqlx::query_scalar(taken).fetch_one(pool).await?)
}

/// Each condition that reads a long value where it is stored unpacks all of it, and PostgreSQL
/// holds on to every copy until it is done with the row.
#[tokio::test]
async fn a_filter_of_many_conditions_unpacks_a_long_value_a_few_times() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let key = |at: usize| format!("Field {at}");
    let mut long: PgRow = (0..50).map(|at| (key(at), json!("Stored"))).collect();
    long.insert("Long".to_string(), json!("a".repeat(100_000)));
    Database::over(pool)
        .store("TableView", FIRST, json!({ "query": long }))
        .await?;

    let keys = |count: usize, asked: &Value| -> Value {
        let keys = (0..count).map(|at| (key(at), asked.clone()));
        keys.collect::<PgRow>().into()
    };
    let names: Vec<String> = (0..200).map(|at| format!("Name {at}")).collect();
    let none_of = json!({ "_type": "IncludesNone", "value": names });
    let is_not = json!({ "_type": "NotEqual", "value": "Something else" });
    let many_values = json!({ "query": keys(5, &none_of) });
    let many_keys = json!({ "filterGroups": {
        "_type": "FilterGroups", "groups": vec![json!({ "query": keys(40, &is_not) }); 32],
        "match": "AnyOf",
    } });
    let globs: Vec<String> = (0..50).map(|at| format!("*Name {at}*")).collect();
    let none_matches = json!({ "_type": "NotWildcard", "value": globs });
    let many_patterns = json!({ "query": keys(5, &none_matches) });
    let groups: Vec<Value> = (0..10)
        .map(|_| json!({ "query": { "_type": "Wildcard", "value": globs } }))
        .collect();
    let many_globs = json!({ "filterGroups": {
        "_type": "FilterGroups", "groups": groups, "match": "NoneOf",
    } });
    let searched = json!({ "_type": "MultiSearch", "value": "Stored", "fields": ["query"] });
    let many_searches: Value = (0..500)
        .map(|at| (format!("search {at}"), searched.clone()))
        .collect::<PgRow>()
        .into();
    for (what, filter) in [
        ("values", many_values),
        ("keys", many_keys),
        ("patterns", many_patterns),
        ("globs", many_globs),
        ("searches", many_searches),
    ] {
        let one = PgPoolOptions::new().max_connections(1);
        let one = one.connect(db.url()).await?;
        let database = Database::over(one.clone());
        // What a connection takes for its first read of these records.
        let short = json!({ "query": { "Field 1": "Stored" } });
        assert_eq!(database.found("TableView", &short).await?, [FIRST]);
        let before = most_memory(&one).await?;
        assert_eq!(
            database.found("TableView", &filter).await?,
            [FIRST],
            "{what}"
        );
        let taken = most_memory(&one).await? - before;
        println!("{what}: {taken} kB");
        assert!(taken < 50_000, "{what}: {taken} kB");
    }
    Ok(())
}

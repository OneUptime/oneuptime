//! The values of a filter as Node reads them, over a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a list is any
//! of its values, an address is compared as it is stored, and a search looks for what was meant.

use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};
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

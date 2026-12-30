//! What a change of an exception does besides: whom it takes the exception from, which release a
//! resolve waits for, and what its activity says of it (#20654).

use crate::support::{TestResult, World};
use ou_db_pg::InteractionProps;
use serde_json::{json, Value};
use uuid::Uuid;

/// A project with two people and two teams.
struct Shop {
    world: World,
    ana: Uuid,
    ben: Uuid,
    web: Uuid,
    mobile: Uuid,
}

impl Shop {
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let team = |name: &'static str| world.insert("Team", json!({ "name": name, "slug": name }));
        let (web, mobile) = (team("web").await?, team("mobile").await?);
        Ok(Some(Self {
            ana: world.add_member("ana").await?,
            ben: world.add_member("ben").await?,
            web,
            mobile,
            world,
        }))
    }

    /// An exception as it stands, that nothing was recorded of.
    async fn exception(&self, columns: &Value) -> TestResult<Uuid> {
        let mut row = json!({
            "primaryEntityId": Uuid::new_v4(), "message": "x is undefined",
            "fingerprint": Uuid::new_v4(),
        });
        for (column, value) in columns.as_object().into_iter().flatten() {
            row[column] = value.clone();
        }
        self.world.insert("TelemetryException", row).await
    }

    /// Writes `change` to an exception, and returns its activity.
    async fn change(&self, exception: Uuid, change: &Value) -> TestResult<Vec<Value>> {
        let owner = self.world.as_owner();
        self.world
            .update("TelemetryException", &[exception], change.clone(), &owner)
            .await?;
        self.activity(exception).await
    }

    /// The entries of an exception's activity, the first first.
    async fn activity(&self, exception: Uuid) -> TestResult<Vec<Value>> {
        let entries = sqlx::query_scalar(
            r#"SELECT jsonb_strip_nulls(jsonb_build_object(
                        'what', "activityType", 'person', "assigneeUserId",
                        'team', "assigneeTeamId", 'release', "release"))
               FROM "TelemetryExceptionActivity"
               WHERE "telemetryExceptionId" = $1 ORDER BY "createdAt""#,
        );
        Ok(entries.bind(exception).fetch_all(&self.world.pool).await?)
    }
}

fn person(id: Uuid) -> Value {
    json!({ "assignToUserId": id })
}

fn team(id: Uuid) -> Value {
    json!({ "assignToTeamId": id })
}

fn both(person: Value, team: Value) -> Value {
    json!({ "assignToUserId": person, "assignToTeamId": team })
}

#[tokio::test]
async fn an_exception_is_one_persons_or_one_teams() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let Shop {
        ana,
        ben,
        web,
        mobile,
        ..
    } = shop;
    let nobody = json!({});
    let of_both = both(json!(ana), json!(web));
    for (before, change, after, entry) in [
        // Given to one, it is taken from the other, in whichever way the write names them.
        (
            person(ana),
            team(web),
            (None, Some(web)),
            json!([{ "what": "Assigned", "team": web }]),
        ),
        (
            person(ana),
            json!({ "assignToTeam": { "_id": web } }),
            (None, Some(web)),
            json!([{ "what": "Assigned", "team": web }]),
        ),
        (
            person(ana),
            both(Value::Null, json!(web)),
            (None, Some(web)),
            json!([{ "what": "Assigned", "team": web }]),
        ),
        (
            team(web),
            person(ben),
            (Some(ben), None),
            json!([{ "what": "Assigned", "person": ben }]),
        ),
        (
            team(web),
            json!({ "assignToUser": { "_id": ben } }),
            (Some(ben), None),
            json!([{ "what": "Assigned", "person": ben }]),
        ),
        (
            person(ana),
            person(ben),
            (Some(ben), None),
            json!([{ "what": "Assigned", "person": ben }]),
        ),
        (
            team(web),
            team(mobile),
            (None, Some(mobile)),
            json!([{ "what": "Assigned", "team": mobile }]),
        ),
        // Both stay where one write names both. Who had it already is not given it again.
        (
            nobody.clone(),
            of_both.clone(),
            (Some(ana), Some(web)),
            json!([{ "what": "Assigned", "person": ana, "team": web }]),
        ),
        (
            of_both.clone(),
            both(json!(ana), json!(mobile)),
            (Some(ana), Some(mobile)),
            json!([{ "what": "Assigned", "team": mobile }]),
        ),
        (
            of_both.clone(),
            team(web),
            (None, Some(web)),
            json!([{ "what": "Assigned", "team": web }]),
        ),
        // Taken from one, it stays with the other.
        (
            of_both.clone(),
            json!({ "assignToTeamId": null }),
            (Some(ana), None),
            json!([{ "what": "Unassigned", "team": web }]),
        ),
        (
            person(ana),
            json!({ "assignToUser": null }),
            (None, None),
            json!([{ "what": "Unassigned", "person": ana }]),
        ),
        (
            team(web),
            both(Value::Null, json!("")),
            (None, None),
            json!([{ "what": "Unassigned", "team": web }]),
        ),
        // What changes nothing says nothing.
        (
            person(ana),
            json!({ "assignToTeamId": null }),
            (Some(ana), None),
            json!([]),
        ),
        (
            person(ana),
            both(json!(ana.to_string().to_uppercase()), Value::Null),
            (Some(ana), None),
            json!([]),
        ),
        (
            nobody.clone(),
            both(Value::Null, Value::Null),
            (None, None),
            json!([]),
        ),
        (
            of_both,
            json!({ "isArchived": true }),
            (Some(ana), Some(web)),
            json!([{ "what": "Archived" }]),
        ),
    ] {
        let exception = shop.exception(&before).await?;
        let activity = shop.change(exception, &change).await?;
        assert_eq!(json!(activity), entry, "{before} and then {change}");
        let owners: (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
            r#"SELECT "assignToUserId", "assignToTeamId" FROM "TelemetryException"
               WHERE "_id" = $1"#,
        )
        .bind(exception)
        .fetch_one(&shop.world.pool)
        .await?;
        assert_eq!(owners, after, "{before} and then {change}");
    }

    // A job tells whom it was given to, and nobody of anything else.
    let wrong: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "TelemetryExceptionActivity"
           WHERE "isAssigneeNotified" = ("activityType" = 'Assigned')"#,
    )
    .fetch_one(&shop.world.pool)
    .await?;
    assert_eq!(wrong, 0);
    Ok(())
}

#[tokio::test]
async fn several_exceptions_are_given_to_a_team_at_once() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let exceptions = [
        shop.exception(&person(shop.ana)).await?,
        shop.exception(&json!({})).await?,
        shop.exception(&team(shop.web)).await?,
    ];
    let change = json!({ "assignToTeam": { "_id": shop.web } });
    let written = shop
        .world
        .update(
            "TelemetryException",
            &exceptions,
            change,
            &shop.world.as_api_key(),
        )
        .await?;
    assert_eq!(written, 3);
    let stored = |column| shop.world.stored("TelemetryException", column, &exceptions);
    assert_eq!(
        json!(stored("assignToUserId").await?),
        json!([null, null, null])
    );
    assert_eq!(
        json!(stored("assignToTeamId").await?),
        json!([shop.web, shop.web, shop.web])
    );
    let given = json!([{ "what": "Assigned", "team": shop.web }]);
    for (exception, activity) in exceptions.into_iter().zip([&given, &given, &json!([])]) {
        assert_eq!(json!(shop.activity(exception).await?), *activity);
    }
    Ok(())
}

#[tokio::test]
async fn a_resolve_waits_for_a_release_only_where_it_names_one() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let open = json!({ "regressedAt": "2026-10-30T10:00:00Z" });
    let resolved = json!({ "isResolved": true });
    let waiting = json!({ "isResolved": true, "resolvedInReleaseAfter": "1.4.0" });
    for (before, change, release, entries) in [
        (
            &open,
            json!({ "isResolved": true, "resolvedInReleaseAfter": " 1.4.0 " }),
            json!("1.4.0"),
            json!([{ "what": "ResolvedInNextRelease", "release": "1.4.0" }]),
        ),
        (
            &open,
            json!({ "isResolved": true, "resolvedInReleaseAfter": "  " }),
            Value::Null,
            json!([{ "what": "Resolved" }]),
        ),
        // A later resolve is one of its own.
        (
            &waiting,
            resolved.clone(),
            Value::Null,
            json!([{ "what": "Resolved" }]),
        ),
        (
            &waiting,
            json!({ "isResolved": true, "resolvedInReleaseAfter": "2.0.0" }),
            json!("2.0.0"),
            json!([{ "what": "ResolvedInNextRelease", "release": "2.0.0" }]),
        ),
        (
            &waiting,
            json!({ "resolvedInReleaseAfter": " 2.0.0" }),
            json!("2.0.0"),
            json!([{ "what": "ResolvedInNextRelease", "release": "2.0.0" }]),
        ),
        (
            &resolved,
            waiting.clone(),
            json!("1.4.0"),
            json!([{ "what": "ResolvedInNextRelease", "release": "1.4.0" }]),
        ),
        // The same again is none.
        (&waiting, waiting.clone(), json!("1.4.0"), json!([])),
        (&resolved, resolved.clone(), Value::Null, json!([])),
        // Nothing else touches the release,
        (
            &waiting,
            json!({ "isArchived": true }),
            json!("1.4.0"),
            json!([{ "what": "Archived" }]),
        ),
        // but a reopening, which waits for none.
        (
            &waiting,
            json!({ "isResolved": false, "resolvedInReleaseAfter": "1.4.0" }),
            Value::Null,
            json!([{ "what": "Reopened" }]),
        ),
        (
            &open,
            json!({ "isResolved": false }),
            Value::Null,
            json!([]),
        ),
    ] {
        let exception = shop.exception(before).await?;
        let activity = shop.change(exception, &change).await?;
        assert_eq!(json!(activity), entries, "{before} and then {change}");
        let row = shop.world.row("TelemetryException", exception).await?;
        assert_eq!(
            row["resolvedInReleaseAfter"], release,
            "{before} and then {change}"
        );
        // It came back before it was resolved, and has not since.
        assert_eq!(
            row["regressedAt"].is_null(),
            row["isResolved"] == true || before["isResolved"] == true,
            "{before} and then {change}"
        );
    }
    Ok(())
}

/// OneUptime reopens an exception with the time that it came back when a fix did not hold.
#[tokio::test]
async fn an_exception_that_came_back_is_not_said_to_be_reopened_by_somebody() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let exception = shop.exception(&json!({ "isResolved": true })).await?;
    let came_back = json!({ "isResolved": false, "regressedAt": "2026-10-30T10:00:00Z" });
    let server = InteractionProps::root();
    shop.world
        .update("TelemetryException", &[exception], came_back, &server)
        .await?;
    let activity = shop.activity(exception).await?;
    assert_eq!(activity, [json!({ "what": "Regressed" })]);
    let row = shop.world.row("TelemetryException", exception).await?;
    assert!(row["regressedAt"].is_string(), "{row}");

    // One write can change all three, and says so in the order of its page.
    let all = json!({ "assignToUserId": shop.ben, "isArchived": true, "isResolved": true });
    let activity = shop.change(exception, &all).await?;
    assert_eq!(
        json!(activity[1..]),
        json!([
            { "what": "Resolved" }, { "what": "Archived" },
            { "what": "Assigned", "person": shop.ben },
        ])
    );
    Ok(())
}

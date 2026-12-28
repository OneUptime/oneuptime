//! An alert that was raised automatically keeps the monitor it has, or none, whoever writes it
//! (#20594): a monitor finds the alerts it has to resolve by the monitor each one names. One that
//! a person made may be moved. Its feed says so, and the on-call rules see its new monitor.

use crate::failed_reads_pg::outside_working_hours;
use crate::incidents_rules_maintenance_pg::{
    id_of, insert_monitor, obj, on_a_deep_stack, owner_props, table, TestResult,
};
use crate::on_call_world::{Kind, OnCallWorld, Severity, ADA};
use crate::rule_entries_pg::World;
use crate::who_is_told_pg::link;
use ou_db_pg::{CreateBy, DbError, InteractionProps, UpdateBy, UserType};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Value};
use uuid::Uuid;

const KEEPS_ITS_MONITOR: &str = "This alert was raised automatically by its monitor, so its monitor cannot be changed or removed. That monitor resolves the alert when it recovers: moved to another monitor, the alert would stay open, and the monitor would raise a duplicate alert on its next breach.";
const GETS_NO_MONITOR: &str = "This alert was raised automatically and has no monitor, so a monitor cannot be attached to it. An alert raised automatically cannot be given a monitor after it is raised.";

/// An alert about `monitor`, raised automatically or made by a person.
async fn alert(w: &World, monitor: Option<Uuid>, is_raised: bool) -> TestResult<Uuid> {
    let alert = json!({
        "projectId": w.p.project_id,
        "title": "Checkout is slow",
        "alertSeverityId": w.p.alert_sev_low,
        "monitorId": monitor,
        "isCreatedAutomatically": is_raised,
    });
    let create_by = CreateBy::new(obj(alert), InteractionProps::root());
    let created = w.service.create_with(table("Alert")?, create_by).await?;
    id_of(&created.record)
}

/// Who may write an alert: a person, an API key, as which a workflow and an AI assistant act too,
/// and OneUptime itself.
fn writers(w: &World) -> [InteractionProps; 3] {
    let person = owner_props(w.p.user_a, w.p.project_id);
    let api_key = InteractionProps {
        user_type: UserType::Api,
        user_id: None,
        api_key_id: Some(Uuid::new_v4().to_string()),
        api_key_name: Some("Deploys".to_string()),
        ..person.clone()
    };
    [person, api_key, InteractionProps::root()]
}

/// Writes `data` to all of `alerts` at once.
async fn write(
    w: &World,
    alerts: &[Uuid],
    data: Value,
    props: &InteractionProps,
) -> TestResult<Result<u64, DbError>> {
    let query = obj(json!({ "_id": { "_type": "Includes", "value": alerts } }));
    let update = UpdateBy::new(query, obj(data), props.clone());
    Ok(w.service.update_by(table("Alert")?, update).await)
}

/// An alert's title and its monitor.
async fn stored(w: &World, alert: Uuid) -> TestResult<(String, Option<Uuid>)> {
    let row = sqlx::query_as(r#"SELECT "title", "monitorId" FROM "Alert" WHERE "_id" = $1"#);
    Ok(row.bind(alert).fetch_one(&w.pool).await?)
}

/// What is written to an alert's monitor under each of its names, with a title beside it.
fn moves_to(monitor: Option<Uuid>) -> [Value; 2] {
    let related = monitor.map(|id| json!({ "_id": id }));
    [
        json!({ "title": "Checkout is down", "monitorId": monitor }),
        json!({ "title": "Checkout is down", "monitor": related }),
    ]
}

#[test]
fn an_alert_that_was_raised_keeps_the_monitor_it_has_pg() -> TestResult {
    on_a_deep_stack(an_alert_that_was_raised_keeps_the_monitor_it_has)
}

async fn an_alert_that_was_raised_keeps_the_monitor_it_has() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let api = insert_monitor(&w.pool, w.p.project_id, "API", w.p.mon_status_op).await?;
    let web = insert_monitor(&w.pool, w.p.project_id, "Web", w.p.mon_status_op).await?;
    // Raised by the monitor, and by an SLO or a security rule.
    let (of_api, of_none) = (
        alert(&w, Some(api), true).await?,
        alert(&w, None, true).await?,
    );

    for writer in writers(&w) {
        for (raised, had, to, said) in [
            (of_api, Some(api), Some(web), KEEPS_ITS_MONITOR),
            (of_api, Some(api), None, KEEPS_ITS_MONITOR),
            (of_none, None, Some(web), GETS_NO_MONITOR),
        ] {
            for data in moves_to(to) {
                let refusal = write(&w, &[raised], data.clone(), &writer).await?;
                assert!(
                    matches!(&refusal, Err(DbError::BadData(words)) if words == said),
                    "{data}: {refusal:?}"
                );
                let before = ("Checkout is slow".to_string(), had);
                assert_eq!(stored(&w, raised).await?, before, "{data}");
            }
        }
    }

    // What an alert has already is no change: the rest of the update is made.
    let as_an_api_may_send_it = api.to_string().to_uppercase();
    let person = &writers(&w)[0];
    for (raised, had, same) in [
        (
            of_api,
            Some(api),
            json!({ "monitorId": as_an_api_may_send_it }),
        ),
        (of_api, Some(api), json!({ "monitor": { "_id": api } })),
        (of_none, None, json!({ "monitor": null })),
        (of_none, None, json!({ "monitorId": null })),
    ] {
        let title = format!("Checkout, with {same}");
        let mut data = same;
        data["title"] = json!(title);
        assert_eq!(write(&w, &[raised], data, person).await??, 1);
        assert_eq!(stored(&w, raised).await?, (title, had));
    }
    Ok(())
}

#[test]
fn several_alerts_are_moved_only_when_each_may_be_pg() -> TestResult {
    on_a_deep_stack(several_alerts_are_moved_only_when_each_may_be)
}

async fn several_alerts_are_moved_only_when_each_may_be() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let api = insert_monitor(&w.pool, w.p.project_id, "API", w.p.mon_status_op).await?;
    let web = insert_monitor(&w.pool, w.p.project_id, "Web", w.p.mon_status_op).await?;
    let by_hand = [
        alert(&w, Some(api), false).await?,
        alert(&w, None, false).await?,
    ];
    let raised = alert(&w, Some(api), true).await?;
    let person = &writers(&w)[0];

    let all = [by_hand[0], by_hand[1], raised];
    let refusal = write(&w, &all, json!({ "monitorId": web }), person).await?;
    assert!(
        matches!(&refusal, Err(DbError::BadData(words)) if words == KEEPS_ITS_MONITOR),
        "{refusal:?}"
    );
    for (alert, had) in all.into_iter().zip([Some(api), None, Some(api)]) {
        assert_eq!(stored(&w, alert).await?.1, had);
    }

    // To the monitor that raised one of them, which leaves that one as it is.
    assert_eq!(
        write(&w, &all, json!({ "monitorId": api }), person).await??,
        3
    );
    assert_eq!(
        write(&w, &by_hand, json!({ "monitorId": web }), person).await??,
        2
    );
    for (alert, has) in all.into_iter().zip([Some(web), Some(web), Some(api)]) {
        assert_eq!(stored(&w, alert).await?.1, has);
    }
    Ok(())
}

/// What an alert's feed says of its edits since it was last read.
async fn edits_told(w: &World, alert: Uuid) -> TestResult<Vec<String>> {
    let told = sqlx::query_scalar(
        r#"DELETE FROM "AlertFeed" WHERE "alertId" = $1 AND "alertFeedEventType" = 'AlertUpdated'
           RETURNING "feedInfoInMarkdown""#,
    );
    Ok(told.bind(alert).fetch_all(&w.pool).await?)
}

#[test]
fn an_alert_made_by_hand_is_moved_and_its_feed_says_so_pg() -> TestResult {
    on_a_deep_stack(an_alert_made_by_hand_is_moved_and_its_feed_says_so)
}

async fn an_alert_made_by_hand_is_moved_and_its_feed_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let api = insert_monitor(&w.pool, w.p.project_id, "API", w.p.mon_status_op).await?;
    let web = insert_monitor(&w.pool, w.p.project_id, "Web", w.p.mon_status_op).await?;
    let id = alert(&w, None, false).await?;
    let of = |heading: &str, name: &str, id: Uuid| {
        let page = format!("/{}/monitors/{id}", w.p.project_id);
        let link = DashboardUrl::default().add_route(&page);
        format!("\n\n**{heading}**:\n\n- [{name}]({link})")
    };
    let added = |name, id| of("🌎 Monitors Added", name, id);
    let removed = |name, id| of("🗑️ Monitors Removed", name, id);

    // The ID column, as the API and workflows write it, and the relation, as the page does.
    let related = |id: Uuid| json!({ "monitor": { "_id": id } });
    for (data, has, said) in [
        (json!({ "monitorId": api }), Some(api), added("API", api)),
        (json!({ "monitorId": api }), Some(api), String::new()),
        (
            json!({ "monitorId": web }),
            Some(web),
            removed("API", api) + &added("Web", web),
        ),
        (json!({ "monitorId": null }), None, removed("Web", web)),
        (related(web), Some(web), added("Web", web)),
        (json!({ "monitor": null }), None, removed("Web", web)),
    ] {
        w.update("Alert", id, data.clone()).await?;
        assert_eq!(stored(&w, id).await?.1, has, "{data}");
        let told = edits_told(&w, id).await?;
        if said.is_empty() {
            assert!(told.is_empty(), "{data}: {told:?}");
            continue;
        }
        let [entry] = told.as_slice() else {
            return Err(format!("{data}: not one entry, but {told:?}").into());
        };
        assert!(entry.starts_with("✏️ Updated [Alert "), "{data}: {entry}");
        assert!(entry.ends_with(&format!(").{said}")), "{data}: {entry}");
    }
    Ok(())
}

/// An alert that waits for working hours is moved to a monitor whose rule pages right away.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_that_waits_pages_at_once_when_the_rule_of_its_new_monitor_lets_it() -> TestResult
{
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let kind = Kind::Alert;
    let rule = async |name: &str, when: &str| -> TestResult<Uuid> {
        let low = Severity::Low;
        w.on_call_rule(kind, name, when, low, &[policy]).await
    };
    let office = rule("Office", "Working Hours").await?;
    outside_working_hours(&w, kind, office).await?;
    let checkout = w.monitor().await?;
    let at_once = rule("Checkout", "Right Away").await?;
    let columns = ("alertOnCallRuleId", "monitorId");
    link(
        &w.pool,
        "AlertOnCallRuleMonitor",
        columns,
        (at_once, checkout),
    )
    .await?;

    let alert = w.open(kind, Severity::Low, &[]).await?;
    w.run_job(0).await?;
    w.settle().await;
    let runs = w.runs(kind, alert).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].status, "Waiting", "{runs:?}");
    assert!(w.people_notified(kind, alert).await?.is_empty());

    let moved = json!({ "monitorId": checkout });
    w.change(kind.table(), alert, moved).await?;
    assert_eq!(w.wait_for_people(kind, alert, 1).await?, ["Ada"]);
    Ok(())
}

//! Long lists that visitors choose from, on PostgreSQL (#18846): the resources of a status page
//! that somebody subscribes to, and the monitors and labels that a form offers. Each holds as
//! many as any other list of a project, and what is chosen is looked up by its id.

use crate::common::{self, send, send_json, TestResult};
use crate::form_ways_in::{FormProject, Target, TestForm, WayIn};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy,
};
use ou_domain_platform::node_rows::LIMIT_PER_PROJECT;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::public_form::register_form_template_hooks;
use ou_domain_platform::state::{PlatformConfig, PlatformStore, RecordingSubscriberNotifier};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use uuid::Uuid;

/// Copies the row `model` of `table` until there are `count` of them, each with a place of its own
/// in their order and, in the column `named`, a name of its own. The ids of all, in that order.
async fn fill(
    pool: &PgPool,
    table: &str,
    named: &str,
    model: Uuid,
    count: u32,
) -> TestResult<Vec<Uuid>> {
    sqlx::query(AssertSqlSafe(format!(
        r#"INSERT INTO "{table}"
           SELECT copy.*
           FROM "{table}" model
           CROSS JOIN generate_series(2, $2) place
           CROSS JOIN LATERAL jsonb_populate_record(model, jsonb_build_object(
               '_id', gen_random_uuid(),
               'slug', gen_random_uuid(),
               'order', place,
               '{named}', 'Number ' || lpad(place::text, 5, '0')
           )) copy
           WHERE model."_id" = $1"#
    )))
    .bind(model)
    .bind(i64::from(count))
    .execute(pool)
    .await?;
    let ids = format!(r#"SELECT "_id" FROM "{table}" ORDER BY "{named}""#);
    Ok(sqlx::query_scalar(AssertSqlSafe(ids))
        .fetch_all(pool)
        .await?)
}

fn row(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The records of `table` that the one incident of `form` names.
async fn named_by(project: &FormProject, form: &TestForm, table: &str) -> TestResult<Vec<Uuid>> {
    let (incident, _) = project.record_of(form, Target::Incident).await?;
    let column = format!("{}Id", table.to_lowercase());
    Ok(sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT "{column}" FROM "Incident{table}" WHERE "incidentId" = $1"#
    )))
    .bind(incident)
    .fetch_all(&project.pool)
    .await?)
}

/// One past the end of a form's list is looked up when an answer names it: a visitor's answer, or
/// that of a template of the form. (A form is saved with at most 100 of them for a question. These
/// forms are written straight to the database.)
#[tokio::test]
async fn the_last_of_many_monitors_or_labels_can_be_chosen_on_a_form() -> TestResult {
    let Some(project) = FormProject::start().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_form_template_hooks(&mut hooks)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let executor = SqlxPgExecutor::new(project.pool.clone(), None);
    let forms = PgService::new(Arc::new(executor), config);
    let router = common::router(Arc::new(project.platform()?));

    let status = json!({ "name": "Up", "color": "#22c55e", "priority": 1 });
    let status = project.add("MonitorStatus", status).await?;
    let monitor =
        json!({ "name": "A monitor", "monitorType": "Website", "currentMonitorStatusId": status });
    let label = json!({ "name": "A label", "color": "#2563eb" });
    for (asked, table, record) in [("monitors", "Monitor", monitor), ("labels", "Label", label)] {
        let model = project.add(table, record.clone()).await?;
        let all = fill(&project.pool, table, "name", model, LIMIT_PER_PROJECT + 1).await?;
        let last = *all.last().ok_or("none was added")?;
        // The question offers two more: one was deleted, the other is another project's.
        let mut gone = [record.clone(), record];
        gone[0]["deletedAt"] = json!("2026-03-01T00:00:00Z");
        gone[1]["projectId"] = json!(Uuid::new_v4());
        let mut offered = all.clone();
        for record in gone {
            offered.push(project.add(table, record).await?);
        }
        let question = [json!({
            "id": "about", "source": "TargetField", "label": "What is it about?",
            "targetField": asked, "allowedOptionIds": offered,
        })];
        let answers = json!({ "title": "The shop is down", "email": "ann@example.com" });

        let form = project.add_form("Report", Target::Incident, &question, json!({}));
        let form = form.await?;
        let page = form.read(&router, WayIn::Link).await?.json()?;
        let mut questions = page["fields"].as_array().into_iter().flatten();
        let about = questions.find(|question| question["id"] == "about");
        let listed = about.and_then(|question| question["options"].as_array());
        let listed = listed.ok_or("the form does not list them")?;
        assert_eq!(listed.len(), LIMIT_PER_PROJECT as usize);
        assert_eq!(listed[1_000]["value"], json!(all[1_000]));
        for id in &offered[all.len()..] {
            let mut answers = answers.clone();
            answers["about"] = json!([id]);
            let refused = form.submit(&router, WayIn::Link, &answers).await?;
            assert_eq!(refused.status, StatusCode::BAD_REQUEST);
            assert_eq!(
                refused.json()?["message"],
                "What is it about? must be chosen from the options the form lists."
            );
        }
        let mut chosen = answers.clone();
        chosen["about"] = json!([last]);
        let submitted = form.submit(&router, WayIn::Link, &chosen).await?;
        assert_eq!(submitted.status, StatusCode::OK, "{}", submitted.text()?);
        assert_eq!(named_by(&project, &form, table).await?, [last]);

        let form = project.add_form("Report", Target::Incident, &question, json!({}));
        let form = form.await?;
        let template = json!({
            "id": "shop", "name": "Shop", "answers": { "about": [last] },
            "fieldSettings": { "about": "Hidden" },
        });
        let update = UpdateBy::new(
            row(&json!({ "_id": form.id })),
            row(&json!({ "templates": [template] })),
            InteractionProps::root(),
        );
        let table_of_forms = find_table("Form").ok_or("no forms")?;
        forms.update_by(table_of_forms, update).await?;
        let body = json!({ "data": { "templateId": "shop", "answers": answers } });
        let submitted = form.post(&router, WayIn::Link, "submit", &body).await?;
        assert_eq!(submitted.status, StatusCode::OK, "{}", submitted.text()?);
        assert_eq!(named_by(&project, &form, table).await?, [last]);
    }
    Ok(())
}

/// The ids of the resources that the list at `address` holds.
async fn listed_at(router: &Router, address: &str) -> TestResult<Value> {
    let answer = send(router, Method::POST, address, &[], None).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let list = answer.json()?;
    let resources = list["data"].as_array().ok_or("not a list")?;
    assert_eq!(list["count"], json!(resources.len()));
    Ok(resources.iter().map(|one| one["_id"].clone()).collect())
}

/// Whoever subscribes to a status page, and whoever changes what they follow, is shown all of its
/// resources, and can choose the last one.
#[tokio::test]
async fn the_last_of_many_resources_of_a_status_page_can_be_subscribed_to() -> TestResult {
    let Some(project) = FormProject::start().await? else {
        return Ok(());
    };
    let page = json!({
        "name": "Status", "isPublicStatusPage": true, "allowSubscribersToChooseResources": true,
    });
    let page = project.add("StatusPage", page).await?.to_string();
    let resource = json!({ "statusPageId": page, "displayName": "A resource", "order": 1 });
    let model = project.add("StatusPageResource", resource).await?;
    let all = fill(
        &project.pool,
        "StatusPageResource",
        "displayName",
        model,
        1_500,
    );
    let all = all.await?;
    let platform = project.platform()?;
    let platform =
        platform.with_subscriber_notifier(Arc::new(RecordingSubscriberNotifier::default()));
    let router = common::router(Arc::new(platform));
    let store = PgPlatformStore::new(project.pool.clone(), &PlatformConfig::default());
    let ann = || store.list_subscribers_with(&page, "subscriberEmail", "ann@example.com");
    let choice = |id: Uuid| {
        json!({ "data": {
            "subscriberEmail": "ann@example.com",
            "isSubscribedToAllResources": false,
            "statusPageResources": [{ "_id": id }],
        } })
    };

    let list = listed_at(&router, &format!("/api/status-page/resources/{page}")).await?;
    assert!(list == json!(all), "not all resources are listed");
    let last = all[all.len() - 1];
    let address = format!("/api/status-page/subscribe/{page}");
    let answer = send_json(&router, Method::POST, &address, &[], &choice(last)).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let subscribed = ann().await?.pop().ok_or("nobody subscribed")?.record;
    assert_eq!(subscribed.subscribed_resource_ids, [last.to_string()]);

    let link = format!("{page}/{}/{}", subscribed.id, subscribed.unsubscribe_token);
    let list = listed_at(&router, &format!("/api/status-page/resources/{link}")).await?;
    assert!(list == json!(all), "not all resources are listed");
    let address = format!("/api/status-page/update-subscription/{link}");
    let answer = send_json(&router, Method::PUT, &address, &[], &choice(all[1_000])).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let subscribed = ann().await?.pop().ok_or("nobody is subscribed")?.record;
    assert_eq!(subscribed.subscribed_resource_ids, [all[1_000].to_string()]);
    Ok(())
}

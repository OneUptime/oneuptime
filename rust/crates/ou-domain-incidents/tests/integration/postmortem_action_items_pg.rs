//! How much a postmortem's action item matters, and where its work is tracked (#16786), as people
//! and workflows save them and as the project's list reads them.

use crate::incidents_rules_maintenance_pg::{
    id_of, obj, on_a_deep_stack, owner_props, table, TestResult,
};
use crate::rule_entries_pg::World;
use ou_db_pg::{CreateBy, FindBy, InteractionProps, UpdateBy, UserType};
use serde_json::{json, Value};
use uuid::Uuid;

const ITEM: &str = "IncidentPostmortemActionItem";
const TICKET: &str = "https://tracker.example.com/browse/OPS-1234";

/// The priority and the link an item is stored with.
async fn stored(w: &World, item: Uuid) -> TestResult<(Option<String>, Option<String>)> {
    let row = sqlx::query_as(
        r#"SELECT "priority", "link" FROM "IncidentPostmortemActionItem" WHERE "_id" = $1"#,
    );
    Ok(row.bind(item).fetch_one(&w.pool).await?)
}

/// The step of a workflow, which acts as an admin of the project.
fn workflow_props(w: &World) -> InteractionProps {
    InteractionProps {
        user_type: UserType::Workflow,
        user_id: None,
        ..owner_props(w.p.user_a, w.p.project_id)
    }
}

#[test]
fn an_action_item_keeps_a_priority_and_the_address_of_its_ticket_pg() -> TestResult {
    on_a_deep_stack(an_action_item_keeps_a_priority_and_the_address_of_its_ticket)
}

async fn an_action_item_keeps_a_priority_and_the_address_of_its_ticket() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let incident = json!({
        "projectId": w.p.project_id,
        "title": "The db is slow",
        "incidentSeverityId": w.p.sev_low,
    });
    let incident = w.create("Incident", incident, json!({})).await?;
    let items = table(ITEM)?;
    let item = |more: Value| {
        let mut item = obj(json!({
            "projectId": w.p.project_id, "incidentId": incident, "title": "Raise the pool",
        }));
        item.extend(obj(more));
        item
    };
    let words = |priority: &str, link: &str| {
        let word = |word: &str| (!word.is_empty()).then(|| word.to_string());
        (word(priority), word(link))
    };

    // Neither is asked for, and the Dashboard sends an address with its type.
    for (sent, kept) in [
        (json!({}), words("", "")),
        (json!({ "priority": "", "link": "" }), words("", "")),
        (
            json!({ "priority": "High", "link": { "_type": "URL", "value": TICKET } }),
            words("High", TICKET),
        ),
        (
            json!({ "priority": "Low", "link": TICKET }),
            words("Low", TICKET),
        ),
    ] {
        let saved = w.create(ITEM, Value::Object(item(sent.clone())), json!({}));
        assert_eq!(stored(&w, saved.await?).await?, kept, "{sent}");
    }

    // A workflow opens the ticket, and writes its address back.
    let bare = w.create(ITEM, Value::Object(item(json!({}))), json!({}));
    let bare = bare.await?;
    let change = async |data: Value| -> TestResult<Result<u64, String>> {
        let update = UpdateBy::by_id(bare, obj(data), workflow_props(&w));
        let answer = w.service.update_by(items, update).await;
        Ok(answer.map_err(|refusal| refusal.to_string()))
    };
    assert_eq!(change(json!({ "link": TICKET })).await?, Ok(1));
    assert_eq!(change(json!({ "priority": "Medium" })).await?, Ok(1));
    assert_eq!(stored(&w, bare).await?, words("Medium", TICKET));

    // What is no address and what is no priority is refused, and said.
    for (sent, said) in [
        (
            json!({ "link": "OPS-1234" }),
            format!("An action item's link is an http or https address, such as {TICKET}, not \"OPS-1234\"."),
        ),
        (
            json!({ "link": "javascript:alert(1)" }),
            format!("An action item's link is an http or https address, such as {TICKET}, not \"javascript:alert(1)\"."),
        ),
        (
            json!({ "priority": "Critical" }),
            "\"Critical\" is not a value of priority. Use one of: High, Medium, Low.".to_string(),
        ),
    ] {
        assert_eq!(change(sent.clone()).await?, Err(said.clone()), "{sent}");
        let create = CreateBy::new(item(sent.clone()), owner_props(w.p.user_a, w.p.project_id));
        let refused = w.service.create_with(items, create).await;
        let refused = refused.err().ok_or("it was not refused")?.to_string();
        assert_eq!(refused, said, "{sent}");
    }
    assert_eq!(stored(&w, bare).await?, words("Medium", TICKET));

    // Emptied again, from the form and from the API.
    assert_eq!(
        change(json!({ "priority": null, "link": "" })).await?,
        Ok(1)
    );
    assert_eq!(stored(&w, bare).await?, words("", ""));
    Ok(())
}

#[test]
fn a_projects_action_items_are_listed_by_how_much_they_matter_pg() -> TestResult {
    on_a_deep_stack(a_projects_action_items_are_listed_by_how_much_they_matter)
}

async fn a_projects_action_items_are_listed_by_how_much_they_matter() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let incident = json!({
        "projectId": w.p.project_id,
        "title": "The db is slow",
        "incidentSeverityId": w.p.sev_low,
    });
    let incident = w.create("Incident", incident, json!({})).await?;
    for (title, priority) in [
        ("Medium", json!("Medium")),
        ("None", Value::Null),
        ("High", json!("High")),
        ("Low", json!("Low")),
    ] {
        let item = json!({
            "projectId": w.p.project_id,
            "incidentId": incident,
            "title": title,
            "priority": priority,
        });
        id_of(
            &w.service
                .create_with(
                    table(ITEM)?,
                    CreateBy::new(obj(item), owner_props(w.p.user_a, w.p.project_id)),
                )
                .await?
                .record,
        )?;
    }
    let titles = async |query: Value, direction: &str| -> TestResult<Vec<String>> {
        let mut find = FindBy::new(obj(query), owner_props(w.p.user_a, w.p.project_id));
        find.select = Some(obj(json!({ "title": true, "priority": true })));
        find.sort = Some(obj(json!({ "priority": direction })));
        let found = w.service.find_with(table(ITEM)?, find).await?;
        let titles = found.rows.iter().map(|row| row["title"].as_str());
        Ok(titles.flatten().map(str::to_string).collect())
    };
    let everything = json!({ "projectId": w.p.project_id });
    assert_eq!(
        titles(everything.clone(), "DESC").await?,
        ["High", "Medium", "Low", "None"]
    );
    assert_eq!(
        titles(everything, "ASC").await?,
        ["None", "Low", "Medium", "High"]
    );
    let pressing = json!({
        "projectId": w.p.project_id,
        "priority": { "_type": "Includes", "value": ["High", "Medium"] },
    });
    assert_eq!(titles(pressing, "DESC").await?, ["High", "Medium"]);
    Ok(())
}

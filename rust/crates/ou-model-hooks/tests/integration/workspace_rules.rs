//! Which updates workspace notification rules are saved to post (#16829): judged, and kept
//! where an edit leaves them out, for every rule the edit writes.

use super::support::{refusal, TestResult, World};
use serde_json::{json, Value};
use uuid::Uuid;

const RULE: &str = "WorkspaceNotificationRule";
const ON_CALL: &str = "On-Call Duty Policy";

const RULES_DISAGREE: &str = "This edit writes one notificationRule to on-call policy rules that post different updates, and leaves updatesToPost out. Send updatesToPost with it (null for every update), or edit the rules one at a time.";

fn rule(event_type: &str, posts: Value) -> Value {
    json!({
        "name": format!("{event_type} rule"),
        "eventType": event_type,
        "workspaceType": "Slack",
        "notificationRule": posts,
    })
}

/// The JSON of rules that post to one channel now, which says nothing of their updates.
fn to_general() -> Value {
    json!({"notificationRule": {"existingChannelNames": "general"}})
}

/// The channel each rule of `rules` posts to, and the updates it posts there: `None` where its
/// JSON says none.
async fn posted(world: &World, rules: &[Uuid]) -> TestResult<Vec<(Value, Option<Value>)>> {
    let stored = world.stored(RULE, "notificationRule", rules).await?;
    let read = |rule: Value| {
        (
            rule["existingChannelNames"].clone(),
            rule.get("updatesToPost").cloned(),
        )
    };
    Ok(stored.into_iter().map(read).collect())
}

#[tokio::test]
async fn an_edit_that_leaves_updates_out_keeps_the_ones_its_on_call_rules_post() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let add = |event_type: &'static str, posts: Value| world.insert(RULE, rule(event_type, posts));
    let quiet = add(
        ON_CALL,
        json!({"updatesToPost": ["OnCallNow", "Overrides"]}),
    )
    .await?;
    let other_order = json!({"updatesToPost": ["Overrides", "OnCallNow"]});
    let as_quiet = add(ON_CALL, other_order).await?;
    let every = add(ON_CALL, json!({"updatesToPost": null})).await?;
    let from_before = add(ON_CALL, json!({})).await?;
    let incidents = add("Incident", json!({})).await?;

    let edited = world
        .update(RULE, &[quiet, as_quiet], to_general(), &owner)
        .await?;
    assert_eq!(edited, 2);
    let mut kept = posted(&world, &[quiet, as_quiet]).await?;
    for (channel, updates) in &mut kept {
        assert_eq!(*channel, json!("general"));
        let updates = updates.as_mut().and_then(Value::as_array_mut);
        let updates = updates.ok_or("no updates were kept")?;
        updates.sort_by_key(Value::to_string);
        assert_eq!(json!(updates), json!(["OnCallNow", "Overrides"]));
    }

    // Rules that post every update go on posting it, and so does an incident's.
    let edited = world
        .update(RULE, &[every, from_before, incidents], to_general(), &owner)
        .await?;
    assert_eq!(edited, 3);
    for (channel, updates) in posted(&world, &[every, from_before, incidents]).await? {
        assert_eq!(channel, json!("general"));
        assert!(updates.is_none_or(|updates| updates.is_null()));
    }

    // One JSON cannot keep different updates.
    let elsewhere = json!({"notificationRule": {"existingChannelNames": "elsewhere"}});
    for rules in [[quiet, every], [quiet, from_before], [incidents, quiet]] {
        let given = world.update(RULE, &rules, elsewhere.clone(), &owner).await;
        assert_eq!(refusal(given), RULES_DISAGREE);
    }
    for (channel, _) in posted(&world, &[quiet, every, from_before, incidents]).await? {
        assert_eq!(channel, json!("general"));
    }
    // Said, it is written to them all.
    let said = json!({"notificationRule": {"updatesToPost": null}});
    world.update(RULE, &[quiet, every], said, &owner).await?;
    assert_eq!(
        posted(&world, &[quiet, every]).await?,
        [
            (Value::Null, Some(Value::Null)),
            (Value::Null, Some(Value::Null))
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_rule_that_changes_its_kind_posts_what_a_new_rule_of_it_does() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let into = |event_type: &str| {
        let mut edit = to_general();
        edit["eventType"] = json!(event_type);
        edit
    };
    let incidents = world.insert(RULE, rule("Incident", json!({}))).await?;
    let on_call = json!({"updatesToPost": ["OnCallNow"]});
    let on_call = world.insert(RULE, rule(ON_CALL, on_call)).await?;

    world
        .update(RULE, &[incidents], into(ON_CALL), &owner)
        .await?;
    world
        .update(RULE, &[on_call], into("Incident"), &owner)
        .await?;
    assert_eq!(
        posted(&world, &[incidents, on_call]).await?,
        [
            (json!("general"), Some(json!(["OnCallNow", "NobodyOnCall"]))),
            // Every update of an incident, none of which is who is on call.
            (json!("general"), None),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_rule_is_saved_to_post_only_updates_its_kind_of_rule_has() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let posts = |updates: Value| json!({"updatesToPost": updates});

    let given = world
        .create(RULE, rule("Monitor", posts(json!(["Owners"]))), &owner)
        .await;
    assert_eq!(
        refusal(given),
        "Monitor rules post every update: leave updatesToPost out."
    );
    let given = world
        .create(RULE, rule(ON_CALL, posts(json!("OnCallNow"))), &owner)
        .await;
    assert_eq!(
        refusal(given),
        "updatesToPost is a list of the updates the rule posts, any of: OnCallNow, OnCallNext, NobodyOnCall, Overrides, PolicyChanges, Owners. Send null to post every update."
    );

    // An edit that does not say what kind of rule it writes is held to each rule's own,
    // whichever of them it reads first.
    let incidents = world.insert(RULE, rule("Incident", json!({}))).await?;
    let alerts = world.insert(RULE, rule("Alert", json!({}))).await?;
    let more_incidents = world.insert(RULE, rule("Incident", json!({}))).await?;
    let postmortems = json!({"notificationRule": posts(json!(["Postmortem"]))});
    for both in [[incidents, alerts], [alerts, more_incidents]] {
        let given = world.update(RULE, &both, postmortems.clone(), &owner).await;
        assert_eq!(
            refusal(given),
            "updatesToPost lists \"Postmortem\", which Alert rules cannot choose. They choose any of: ResolvedAndReopened, StateChanges, SeverityChanges, PrivateNotes, Owners, Paging, AI, Edits, CustomFields, Reminders, Other."
        );
        assert_eq!(
            world.stored(RULE, "notificationRule", &both).await?,
            [json!({}), json!({})]
        );
    }
    let given = world
        .update(RULE, &[incidents], postmortems, &owner)
        .await?;
    assert_eq!(given, 1);
    let mention = json!({"notificationRule": {"shouldMentionWhoIsOnCall": true}});
    let given = world.update(RULE, &[alerts], mention, &owner).await;
    assert_eq!(
        refusal(given),
        "Alert rules do not mention who is on call: leave shouldMentionWhoIsOnCall out. On-call policy rules can."
    );
    Ok(())
}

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

#[tokio::test]
async fn a_rule_with_a_setting_that_cannot_work_is_refused_created_or_changed() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let in_teams = |event_type: &str, posts: Value| {
        let mut rule = rule(event_type, posts);
        rule["workspaceType"] = json!("MicrosoftTeams");
        rule
    };
    let cannot_work = [
        (
            rule("Incident", json!({"updatesToPost": ["State Changes"]})),
            "updatesToPost lists \"State Changes\", which Incident rules cannot choose. They choose any of: ResolvedAndReopened, StateChanges, SeverityChanges, ",
        ),
        (
            rule("Monitor", json!({"shouldPostUpdatesInThread": true})),
            "Monitor rules cannot post updates in a thread: leave shouldPostUpdatesInThread out. Incident, alert, episode and scheduled maintenance rules can.",
        ),
        (
            in_teams("Incident", json!({"shouldBroadcastKeyUpdatesInChannel": true})),
            "MicrosoftTeams rules cannot mirror thread replies to the channel: leave shouldBroadcastKeyUpdatesInChannel out. Slack rules can.",
        ),
        (
            rule("Incident", json!({"shouldMentionWhoIsOnCall": true})),
            "Incident rules do not mention who is on call: leave shouldMentionWhoIsOnCall out. On-call policy rules can.",
        ),
        (
            rule("Incident", json!({"shouldMentionWhoIsOnCall": "yes"})),
            "shouldMentionWhoIsOnCall is true or false: whether a hand-off's line mentions the person who comes on call.",
        ),
    ];
    for (row, why) in cannot_work {
        let refused = refusal(world.create(RULE, row.clone(), &owner).await);
        assert!(refused.starts_with(why), "{refused}");
        let mut saved = row.clone();
        saved["notificationRule"] = json!({});
        let saved = world.insert(RULE, saved).await?;
        let edit = json!({"notificationRule": row["notificationRule"]});
        let refused = refusal(world.update(RULE, &[saved], edit, &owner).await);
        assert!(refused.starts_with(why), "{refused}");
        assert_eq!(
            world.stored(RULE, "notificationRule", &[saved]).await?,
            [json!({})]
        );
    }
    Ok(())
}

/// The JSON of a rule with one condition, on what `checked` names.
fn on_any_of(checked: &str, ids: &[String]) -> Value {
    json!({
        "filterCondition": "All",
        "filters": [{"checkOn": checked, "conditionType": "Contains Any", "value": ids}],
    })
}

#[tokio::test]
async fn a_rules_conditions_name_people_teams_and_policies_of_its_project() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let elsewhere = world.add_project("Elsewhere").await?;
    let policy = |name: &str, more: Value| {
        let mut policy = json!({"name": name, "slug": name});
        for (column, value) in more.as_object().into_iter().flatten() {
            policy[column.as_str()] = value.clone();
        }
        world.insert("OnCallDutyPolicy", policy)
    };
    let pages = policy("pages", json!({})).await?;
    let archived = policy("archived", json!({"isArchived": true})).await?;
    let theirs = policy("theirs", json!({"projectId": elsewhere})).await?;
    let stranger = world.add_user("eve").await?;

    // Ids are written as the database writes them, which is how they are compared.
    for (kind, checked, ours) in [
        ("Incident", "Incident Owner", vec![world.owner, world.team]),
        (ON_CALL, "On-Call Policy", vec![pages]),
    ] {
        let ours: Vec<String> = ours.iter().map(Uuid::to_string).collect();
        let typed: Vec<String> = ours
            .iter()
            .map(|id| format!(" {} ", id.to_uppercase()))
            .collect();
        let created = world
            .create(RULE, rule(kind, on_any_of(checked, &typed)), &owner)
            .await?;
        let stored = world.row(RULE, created).await?;
        assert_eq!(
            stored["notificationRule"]["filters"][0]["value"],
            json!(ours)
        );
    }

    let person = |id: Uuid| {
        format!("The \"Incident Owner\" condition names a person or team that is not in this project: {id}. Pick people and teams of the project.")
    };
    let no_policy = |id: Uuid| {
        format!("The \"On-Call Policy\" condition names an on-call policy that is not in this project, or is archived: {id}. Pick one of the project's on-call policies.")
    };
    let no_id = "Invalid ID in the \"On-Call Policy\" condition: \"payments\". An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".";
    for (kind, checked, named, why) in [
        (
            "Incident",
            "Incident Owner",
            stranger.to_string(),
            person(stranger),
        ),
        (
            ON_CALL,
            "On-Call Policy",
            theirs.to_string(),
            no_policy(theirs),
        ),
        (
            ON_CALL,
            "On-Call Policy",
            archived.to_string(),
            no_policy(archived),
        ),
        (
            ON_CALL,
            "On-Call Policy",
            "payments".to_string(),
            no_id.to_string(),
        ),
    ] {
        let posts = on_any_of(checked, std::slice::from_ref(&named));
        let created = world.create(RULE, rule(kind, posts.clone()), &owner).await;
        assert_eq!(refusal(created), why);
        let saved = world.insert(RULE, rule(kind, json!({}))).await?;
        let edit = json!({"notificationRule": posts});
        let edited = world.update(RULE, &[saved], edit, &owner).await;
        assert_eq!(refusal(edited), why);
    }

    // Who left the project, or a policy archived since, stays in the rule that names them.
    let left = on_any_of("Incident Owner", &[stranger.to_string()]);
    let names_them = world.insert(RULE, rule("Incident", left)).await?;
    let said = [stranger.to_string().to_uppercase(), world.owner.to_string()];
    let edit = json!({"notificationRule": on_any_of("Incident Owner", &said)});
    world
        .update(RULE, &[names_them], edit.clone(), &owner)
        .await?;
    let stored = world.row(RULE, names_them).await?;
    assert_eq!(
        stored["notificationRule"]["filters"][0]["value"],
        json!([stranger, world.owner])
    );
    // Not in another rule of the same edit.
    let other = world.insert(RULE, rule("Incident", json!({}))).await?;
    let edited = world.update(RULE, &[names_them, other], edit, &owner).await;
    assert_eq!(refusal(edited), person(stranger));
    Ok(())
}

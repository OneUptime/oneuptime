//! What workspace notification rules are saved with: the updates they post (#16829), judged, and
//! kept where an edit leaves them out, for every rule the edit writes; conditions that a record can
//! match, and somewhere to post (#20598).

use super::support::{refusal, TestResult, World};
use ou_db_pg::InteractionProps;
use ou_model_hooks::workspace_conditions::ConditionType;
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

/// The JSON of a rule that posts to `channel`, and what `more` says of it.
fn posts_to(channel: &str, mut more: Value) -> Value {
    more["shouldPostToExistingChannel"] = json!(true);
    more["existingChannelNames"] = json!(channel);
    more
}

/// An edit of rules to post to one channel now, which says nothing of their updates.
fn to_general() -> Value {
    json!({"notificationRule": posts_to("general", json!({}))})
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
    let elsewhere = json!({"notificationRule": posts_to("elsewhere", json!({}))});
    for rules in [[quiet, every], [quiet, from_before], [incidents, quiet]] {
        let given = world.update(RULE, &rules, elsewhere.clone(), &owner).await;
        assert_eq!(refusal(given), RULES_DISAGREE);
    }
    for (channel, _) in posted(&world, &[quiet, every, from_before, incidents]).await? {
        assert_eq!(channel, json!("general"));
    }
    // Said, it is written to them all.
    let said = json!({"notificationRule": posts_to("elsewhere", json!({"updatesToPost": null}))});
    world.update(RULE, &[quiet, every], said, &owner).await?;
    assert_eq!(
        posted(&world, &[quiet, every]).await?,
        [
            (json!("elsewhere"), Some(Value::Null)),
            (json!("elsewhere"), Some(Value::Null))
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
    let posts = |updates: Value| posts_to("general", json!({"updatesToPost": updates}));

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
        (
            rule("Monitor", json!({"descriptionToPost": "Short"})),
            "descriptionToPost is how much of a description the rule posts, one of: Full, FirstLines, None. Leave it out to post all of it.",
        ),
        (
            rule("Incident", json!({"descriptionToPost": false})),
            "descriptionToPost is how much of a description the rule posts, one of: Full, FirstLines, None.",
        ),
        (
            rule("Service Level Objective", json!({"descriptionToPost": "None"})),
            "Service Level Objective rules post no description: leave descriptionToPost out.",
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

#[tokio::test]
async fn a_rule_posts_as_much_of_a_description_as_it_is_saved_to() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let posts = |choice: Value| posts_to("general", json!({"descriptionToPost": choice}));
    let stored = |id: Uuid| {
        let world = &world;
        async move {
            let rules = world.stored(RULE, "notificationRule", &[id]).await?;
            let rule = rules.into_iter().next().ok_or("the rule is gone")?;
            TestResult::<Option<Value>>::Ok(rule.get("descriptionToPost").cloned())
        }
    };
    for kind in ["Incident", "Alert Episode", "Monitor", ON_CALL] {
        for choice in [
            json!("Full"),
            json!("FirstLines"),
            json!("None"),
            Value::Null,
        ] {
            let created = world
                .create(RULE, rule(kind, posts(choice.clone())), &owner)
                .await?;
            assert_eq!(stored(created).await?, Some(choice), "{kind}");
        }
    }
    // Left out of an edit, it is all of the description again, as every other setting is off.
    let short = world
        .create(RULE, rule("Alert", posts(json!("FirstLines"))), &owner)
        .await?;
    world.update(RULE, &[short], to_general(), &owner).await?;
    assert_eq!(stored(short).await?, None);
    Ok(())
}

/// The JSON of a rule with one condition, posting to a channel.
fn when(condition: Value) -> Value {
    posts_to(
        "general",
        json!({"filterCondition": "All", "filters": [condition]}),
    )
}

/// The JSON of a rule with one condition, on what `checked` names.
fn on_any_of(checked: &str, ids: &[String]) -> Value {
    when(json!({"checkOn": checked, "conditionType": "Contains Any", "value": ids}))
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

/// A record that conditions can name: its name is all that is told of it.
async fn named(world: &World, table: &str, name: &str, more: Value) -> TestResult<Uuid> {
    let mut row = json!({"name": name, "slug": name.to_lowercase(), "color": "#ff0000"});
    for (column, value) in more.as_object().into_iter().flatten() {
        row[column.as_str()] = value.clone();
    }
    world.insert(table, row).await
}

/// A rule could be saved with conditions that no record matches, or with nowhere to post, and then
/// never posted, with nothing to say why (#20598).
#[tokio::test]
async fn a_rule_that_could_never_post_is_refused_whoever_saves_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let elsewhere = world.add_project("Elsewhere").await?;
    let severity = |name: &'static str, order: u8, mut more: Value| {
        more["order"] = json!(order);
        named(&world, "IncidentSeverity", name, more)
    };
    let archived = severity("Old", 1, json!({"isArchived": true})).await?;
    let theirs = severity("Theirs", 2, json!({"projectId": elsewhere})).await?;
    let deleted = Uuid::new_v4();
    let label = named(&world, "Label", "Payments", json!({})).await?;

    let title = |how: Value, value: Value| {
        when(json!({"checkOn": "Incident Title", "conditionType": how, "value": value}))
    };
    let mut says_neither = title(json!("Contains"), json!("db"));
    says_neither["filterCondition"] = Value::Null;
    let mut says_all_in_small_letters = title(json!("Contains"), json!("db"));
    says_all_in_small_letters["filterCondition"] = json!("all");
    let fields = "Set checkOn to one of: Incident Title, Incident Description, Incident Severity, Incident State, Incident Labels, Incident Owner, Monitor Labels, Monitors.";
    let text_ways = "Set conditionType to one of: Equal To, Not Equal To, Contains, Not Contains, Starts With, Ends With.";
    let no_severity = |id: Uuid| {
        format!("The \"Incident Severity\" condition names an incident severity that is not in this project, or is archived: {id}. Pick one of the project's incident severities.")
    };
    let nowhere = "The rule has nowhere to post. Turn on shouldCreateNewChannel, or shouldPostToExistingChannel with the channels in existingChannelNames.";
    let all_or_any = "filterCondition must be All or Any: whether a record has to match all of the conditions, or any one of them.";
    for (kind, posts, why) in [
        ("Incident", says_neither, all_or_any.to_string()),
        ("Incident", says_all_in_small_letters, all_or_any.to_string()),
        (
            "Incident",
            posts_to("general", json!({"filterCondition": "All", "filters": {}})),
            "filters is a list of conditions, each with checkOn, conditionType and value. Leave it out to match every record.".to_string(),
        ),
        (
            "Incident",
            on_any_of("Alert Severity", &[label.to_string()]),
            format!("\"Alert Severity\" is not a field of Incident conditions. {fields}"),
        ),
        (
            "Incident",
            when(json!({"conditionType": "Contains", "value": "db"})),
            format!("A condition has no checkOn, which names the field it checks. {fields}"),
        ),
        (
            "Incident",
            title(json!("Equals"), json!("db")),
            format!("The \"Incident Title\" condition cannot compare by \"Equals\". {text_ways}"),
        ),
        (
            "Incident",
            title(json!("True"), Value::Null),
            format!("The \"Incident Title\" condition cannot compare by \"True\". {text_ways}"),
        ),
        (
            "Incident",
            title(Value::Null, json!("db")),
            format!("The \"Incident Title\" condition has no conditionType, which says how it compares. {text_ways}"),
        ),
        (
            "Incident",
            title(json!("Contains"), Value::Null),
            "The \"Incident Title\" condition needs a value: the text to compare with.".to_string(),
        ),
        (
            "Incident",
            title(json!("Contains"), json!("  ")),
            "The \"Incident Title\" condition needs a value: the text to compare with.".to_string(),
        ),
        (
            "Incident",
            on_any_of("Incident Labels", &[]),
            "The \"Incident Labels\" condition needs a value: the IDs of labels of the project.".to_string(),
        ),
        (
            "Incident",
            on_any_of("Incident Severity", &["Critical".to_string()]),
            "Invalid ID in the \"Incident Severity\" condition: \"Critical\". An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".".to_string(),
        ),
        (
            "Incident",
            on_any_of("Incident Severity", &[deleted.to_string()]),
            no_severity(deleted),
        ),
        (
            "Incident",
            on_any_of("Incident Severity", &[archived.to_string()]),
            no_severity(archived),
        ),
        (
            "Incident",
            on_any_of("Incident Severity", &[theirs.to_string()]),
            no_severity(theirs),
        ),
        (
            "Service Level Objective",
            on_any_of("SLO Status Change", &["Healthy".to_string(), "At risk".to_string()]),
            "The \"SLO Status Change\" condition names \"At risk\", which is not in its list. Pick any of: Became At Risk, Budget exhausted, Healthy again.".to_string(),
        ),
        ("Incident", json!({}), nowhere.to_string()),
        // One that is switched off is as good as none.
        (
            "Incident",
            json!({"shouldPostToExistingChannel": false, "existingChannelNames": "general"}),
            nowhere.to_string(),
        ),
    ] {
        for props in [world.as_owner(), InteractionProps::root()] {
            let mut row = rule(kind, posts.clone());
            row["projectId"] = json!(world.project);
            let created = world.create(RULE, row, &props).await;
            assert_eq!(refusal(created), why, "{posts}");
            // Changed into one, it stays what it was.
            let before = posts_to("general", json!({}));
            let saved = world.insert(RULE, rule(kind, before.clone())).await?;
            let edit = json!({"notificationRule": posts});
            let edited = world.update(RULE, &[saved], edit, &props).await;
            assert_eq!(refusal(edited), why, "{posts}");
            assert_eq!(
                world.stored(RULE, "notificationRule", &[saved]).await?,
                [before]
            );
        }
    }
    Ok(())
}

/// The fields of one kind of record are not another's, and a security case has no channel of its
/// own, so a change of the kind alone is held to what the rule says already.
#[tokio::test]
async fn a_rule_that_changes_its_kind_can_post_as_one_of_the_new_kind() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let titled = json!({"checkOn": "Incident Title", "conditionType": "Contains", "value": "db"});
    for (posts, into, why) in [
        (
            when(titled),
            "Alert",
            "\"Incident Title\" is not a field of Alert conditions. Set checkOn to one of: Alert Title, Alert Description, Alert Severity, Alert State, Alert Labels, Alert Owner, Monitor Labels, Monitors.",
        ),
        (
            json!({"shouldCreateNewChannel": true}),
            "Security Case",
            "The rule has nowhere to post. Turn on shouldPostToExistingChannel with the channels in existingChannelNames.",
        ),
    ] {
        let saved = world.insert(RULE, rule("Incident", posts)).await?;
        let edit = json!({"eventType": into});
        let edited = world.update(RULE, &[saved], edit.clone(), &owner).await;
        assert_eq!(refusal(edited), why);
        let posts = posts_to("general", json!({}));
        let saved = world.insert(RULE, rule("Incident", posts)).await?;
        assert_eq!(world.update(RULE, &[saved], edit, &owner).await?, 1);
    }
    Ok(())
}

/// Each way of comparing that the rule form offers for a field, and the two that ask nothing but
/// whether it is empty.
#[tokio::test]
async fn a_rule_with_conditions_the_form_makes_is_saved_as_it_is() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let severity = named(&world, "IncidentSeverity", "Critical", json!({"order": 1})).await?;
    let label = named(&world, "Label", "Payments", json!({})).await?;
    let text_ways = [
        ConditionType::EqualTo,
        ConditionType::NotEqualTo,
        ConditionType::Contains,
        ConditionType::NotContains,
        ConditionType::StartsWith,
        ConditionType::EndsWith,
    ];
    let picks = [ConditionType::ContainsAny, ConditionType::NotContains];
    let of_many = [
        ConditionType::ContainsAny,
        ConditionType::NotContains,
        ConditionType::ContainsAll,
    ];
    for (kind, field, ways, value) in [
        ("Incident", "Incident Title", &text_ways[..], json!("db")),
        (
            "Incident",
            "Incident Severity",
            &picks[..],
            json!([severity]),
        ),
        ("Incident", "Incident Labels", &of_many[..], json!([label])),
        (
            "Incident",
            "Incident Owner",
            &picks[..],
            json!([world.owner, world.team]),
        ),
        (
            "Monitor",
            "Monitor Type",
            &picks[..],
            json!(["Website", "API"]),
        ),
        (
            "Service Level Objective",
            "Error Budget Policy Change",
            &picks[..],
            json!(["Deployments frozen"]),
        ),
    ] {
        for how in ways {
            let how = how.as_str();
            let condition = json!({"checkOn": field, "conditionType": how, "value": value});
            let posts = when(condition);
            let saved = world
                .create(RULE, rule(kind, posts.clone()), &owner)
                .await?;
            let stored = world.row(RULE, saved).await?;
            assert_eq!(stored["notificationRule"], posts, "{field} {how}");
        }
        for how in ["Is Empty", "Is Not Empty"] {
            let posts = when(json!({"checkOn": field, "conditionType": how}));
            world.create(RULE, rule(kind, posts), &owner).await?;
        }
    }
    // Without conditions a rule is for every record, whether it says All, Any or neither.
    for posts in [
        json!({}),
        json!({"filters": []}),
        json!({"filterCondition": "Any", "filters": null}),
    ] {
        let posts = posts_to("general", posts);
        let saved = world
            .create(RULE, rule("Incident", posts.clone()), &owner)
            .await?;
        assert_eq!(world.row(RULE, saved).await?["notificationRule"], posts);
    }
    // One that only starts a video call has it posted where the incident's other messages go.
    let call = json!({"shouldStartVideoCall": true, "videoCallSource": Uuid::new_v4()});
    world.create(RULE, rule("Incident", call), &owner).await?;
    Ok(())
}

#[tokio::test]
async fn a_rule_from_before_goes_on_naming_what_was_deleted_since() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let label = named(&world, "Label", "Payments", json!({})).await?;
    let deleted = Uuid::new_v4();
    let conditions = |labels: Value| {
        posts_to(
            "general",
            json!({"filterCondition": "All", "filters": [
                {"checkOn": "Incident Severity", "conditionType": "Contains Any", "value": [deleted]},
                {"checkOn": "Incident Labels", "conditionType": "Contains Any", "value": labels},
            ]}),
        )
    };
    let before = conditions(json!([deleted]));
    let saved = world.insert(RULE, rule("Incident", before)).await?;
    for (edit, labels) in [
        (json!({"name": "Night"}), json!([deleted])),
        (
            json!({"notificationRule": conditions(json!([deleted, label]))}),
            json!([deleted, label]),
        ),
    ] {
        assert_eq!(world.update(RULE, &[saved], edit, &owner).await?, 1);
        assert_eq!(
            world.stored(RULE, "notificationRule", &[saved]).await?,
            [conditions(labels)]
        );
    }

    // What could never post before is changed as it was in everything else, and put right with it.
    let unfinished = json!({"filterCondition": "All", "filters": [{"checkOn": "Severity"}]});
    let unfinished = world.insert(RULE, rule("Incident", unfinished)).await?;
    for edit in [json!({"name": "Night"}), to_general()] {
        assert_eq!(world.update(RULE, &[unfinished], edit, &owner).await?, 1);
    }
    Ok(())
}

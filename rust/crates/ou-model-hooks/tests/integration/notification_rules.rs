//! People's on-call notification rules (#16808): whose rule it is, whose phone it rings, what it
//! may say, and what the audit log is told when somebody changes another person's.

use super::support::{refusal, TestResult, World};
use ou_db_pg::{AuditEvent, InteractionProps};
use serde_json::{json, Value};
use uuid::Uuid;

const RULE: &str = "UserNotificationRule";
const CHANNEL: &str = "CustomNotificationChannel";
const RULE_TYPE: &str = "When incident is created";

/// A way of reaching a person: its table, its id column, its relation and its name.
type Method = (&'static str, &'static str, &'static str, &'static str);

const EMAIL: Method = ("UserEmail", "userEmailId", "userEmail", "Email");
const PUSH: Method = ("UserPush", "userPushId", "userPush", "Push");

const METHODS: [Method; 10] = [
    EMAIL,
    ("UserSMS", "userSmsId", "userSms", "SMS"),
    ("UserCall", "userCallId", "userCall", "Call"),
    ("UserWhatsApp", "userWhatsAppId", "userWhatsApp", "WhatsApp"),
    ("UserTelegram", "userTelegramId", "userTelegram", "Telegram"),
    ("UserSlack", "userSlackId", "userSlack", "Slack"),
    (
        "UserMicrosoftTeams",
        "userMicrosoftTeamsId",
        "userMicrosoftTeams",
        "Microsoft Teams",
    ),
    (
        "UserMattermost",
        "userMattermostId",
        "userMattermost",
        "Mattermost",
    ),
    PUSH,
    ("UserWebhook", "userWebhookId", "userWebhook", "Webhook"),
];

/// A way of reaching `person`, as they set it up themselves.
async fn method_of(world: &World, person: Uuid, method: Method) -> TestResult<Uuid> {
    let unique = Uuid::new_v4().simple().to_string();
    let mut row = match method.0 {
        "UserEmail" => json!({"email": format!("{unique}@example.com"), "verificationCode": "1"}),
        "UserSMS" | "UserCall" | "UserWhatsApp" => {
            json!({"phone": "+15550100", "verificationCode": "1"})
        }
        "UserTelegram" => json!({"verificationCode": "1"}),
        "UserPush" => json!({"deviceToken": unique, "deviceType": "ios"}),
        "UserWebhook" => json!({"name": unique, "webhookUrl": "https://example.com/hook"}),
        _ => json!({}),
    };
    row["userId"] = json!(person);
    world.insert(method.0, row).await
}

/// A rule of `person`'s, as they set it up themselves.
async fn rule_of(world: &World, person: Uuid, mut rule: Value) -> TestResult<Uuid> {
    rule["userId"] = json!(person);
    rule["ruleType"] = json!(RULE_TYPE);
    world.insert(RULE, rule).await
}

/// A rule somebody writes now, of this rule type.
fn new_rule(mut rule: Value) -> Value {
    rule["ruleType"] = json!(RULE_TYPE);
    rule
}

fn not_theirs(label: &str, sent_in: &str) -> String {
    format!("The {label} notification method referenced by this rule belongs to a different user. A notification rule can only use notification methods owned by the user the rule belongs to. The offending value was sent in {sent_in}.")
}

const REACHES_NOBODY: &str = "Call, SMS, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost, Webhook, Custom Channel, Email, or Push notification is required";
const OPTED_OUT_WITH_A_METHOD: &str = "An opt-out notification rule cannot have a notification method. Remove the notification method, or turn off opt-out.";
const ONLY_PUSH_REPEATS: &str = "Only push notification rules can repeat until acknowledged.";

/// An administrator may set up another person's rules, with that person's methods and never with
/// their own - whichever of the ten it is, and whichever of its two names it is sent under.
#[tokio::test]
async fn an_administrator_cannot_send_somebody_else_s_pages_to_themselves() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (admin, linus) = (
        world.add_member("grace").await?,
        world.add_member("linus").await?,
    );
    let as_admin = world.as_person(admin, "ProjectAdmin");
    let as_linus = world.as_person(linus, "ProjectMember");
    for method in METHODS {
        let (_, id_column, relation, label) = method;
        let admins = method_of(&world, admin, method).await?;
        let his = method_of(&world, linus, method).await?;
        let email = method_of(&world, linus, EMAIL).await?;
        let rule = rule_of(&world, linus, json!({"userEmailId": email})).await?;

        // A method named by its relation alone is in its id column too by the time it is checked.
        for named in [
            json!({ id_column: admins }),
            json!({ relation: {"_id": admins} }),
        ] {
            let changed = world.update(RULE, &[rule], named.clone(), &as_admin).await;
            assert_eq!(refusal(changed), not_theirs(label, id_column));
            let mut for_linus = new_rule(named.clone());
            for_linus["userId"] = json!(linus);
            let created = world.create(RULE, for_linus, &as_admin).await;
            assert_eq!(refusal(created), not_theirs(label, id_column));
            // Nor may a person copy their own pages to somebody else.
            let created = world.create(RULE, new_rule(named), &as_linus).await;
            assert_eq!(refusal(created), not_theirs(label, id_column));
        }
        // The one that is his does not hide the one that is not.
        let both = json!({ id_column: his, relation: {"_id": admins} });
        let changed = world.update(RULE, &[rule], both.clone(), &as_admin).await;
        assert_eq!(refusal(changed), not_theirs(label, relation));
        let mut for_linus = new_rule(both);
        for_linus["userId"] = json!(linus);
        let created = world.create(RULE, for_linus, &as_admin).await;
        assert_eq!(refusal(created), not_theirs(label, relation));
        assert_eq!(
            world.stored(RULE, "userEmailId", &[rule]).await?,
            [json!(email)]
        );

        world
            .update(RULE, &[rule], json!({ id_column: his }), &as_admin)
            .await?;
        assert_eq!(world.stored(RULE, id_column, &[rule]).await?, [json!(his)]);
        let mut for_linus = new_rule(json!({ relation: {"_id": his} }));
        for_linus["userId"] = json!(linus);
        let created = world.create(RULE, for_linus, &as_admin).await?;
        let stored = world.row(RULE, created).await?;
        assert_eq!(
            (&stored["userId"], &stored[id_column]),
            (&json!(linus), &json!(his))
        );

        let nobodys = json!({ id_column: Uuid::new_v4() });
        let changed = refusal(world.update(RULE, &[rule], nobodys, &as_admin).await);
        let not_there = "This notification rule references records that are not in this project: ";
        assert!(changed.starts_with(not_there), "{label}: {changed}");
    }
    Ok(())
}

/// The owner a rule has in the database decides whose methods it may use, also where the write
/// names somebody else as its owner, or reaches the rules of several people.
#[tokio::test]
async fn the_rule_s_owner_is_the_one_the_database_holds() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (admin, linus, ken) = (
        world.add_member("grace").await?,
        world.add_member("linus").await?,
        world.add_member("ken").await?,
    );
    let as_admin = world.as_person(admin, "ProjectAdmin");
    let admins = method_of(&world, admin, EMAIL).await?;
    let linus_email = method_of(&world, linus, EMAIL).await?;
    let ken_email = method_of(&world, ken, EMAIL).await?;

    // Named by the relation alone, the owner is still not whoever writes the rule.
    let hijack = new_rule(json!({"user": {"_id": linus}, "userEmailId": admins}));
    let created = world.create(RULE, hijack, &as_admin).await;
    assert_eq!(refusal(created), not_theirs("Email", "userEmailId"));
    let two_owners =
        new_rule(json!({"userId": admin, "user": {"_id": linus}, "userEmailId": admins}));
    assert_eq!(
        refusal(world.create(RULE, two_owners, &as_admin).await),
        format!("This notification rule names two different users: userId says {admin} and user says {linus}. Send only one of them.")
    );
    // A rule that names nobody is the writer's own.
    let own = new_rule(json!({"userEmailId": linus_email}));
    let as_linus = world.as_person(linus, "ProjectMember");
    let own = world.create(RULE, own, &as_linus).await?;
    assert_eq!(world.stored(RULE, "userId", &[own]).await?, [json!(linus)]);

    let linus_rule = rule_of(&world, linus, json!({"userEmailId": linus_email})).await?;
    let ken_rule = rule_of(&world, ken, json!({"userEmailId": ken_email})).await?;
    let another_of_linus = method_of(&world, linus, EMAIL).await?;
    let change = json!({"userEmailId": another_of_linus});
    let changed = world
        .update(RULE, &[linus_rule, ken_rule], change.clone(), &as_admin)
        .await;
    assert_eq!(refusal(changed), not_theirs("Email", "userEmailId"));
    assert_eq!(
        world
            .stored(RULE, "userEmailId", &[linus_rule, ken_rule])
            .await?,
        [json!(linus_email), json!(ken_email)]
    );
    assert_eq!(
        world.update(RULE, &[linus_rule], change, &as_admin).await?,
        1
    );

    // OneUptime's own writes name what they found themselves.
    let root = InteractionProps::root();
    world
        .update(RULE, &[ken_rule], json!({"userEmailId": admins}), &root)
        .await?;
    Ok(())
}

/// Somebody else's rule is written for a person who joined the project it is written in.
#[tokio::test]
async fn a_rule_is_written_for_a_member_of_the_project() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let admin = world.add_member("grace").await?;
    let as_admin = world.as_person(admin, "ProjectAdmin");
    let stranger = world.add_user("eve").await?;
    let invited = world.add_user("ken").await?;
    let invitation =
        json!({"teamId": world.team, "userId": invited, "hasAcceptedInvitation": false});
    world.insert("TeamMember", invitation).await?;
    for (person, sentence) in [
        // Somebody who is not even invited is not a person of the project a record may name.
        (stranger, format!("This notification rule references records that are not in this project: User \"{stranger}\". Please pick values from this project and try again.")),
        (invited, format!("Cannot create a notification rule for user {invited} because they are not a member of this project.")),
    ] {
        let email = method_of(&world, person, EMAIL).await?;
        let rule = new_rule(json!({"userId": person, "userEmailId": email}));
        for props in [&as_admin, &world.as_api_key()] {
            let created = world.create(RULE, rule.clone(), props).await;
            assert_eq!(refusal(created), sentence);
        }
    }
    // An API key is nobody, so its rule has to say whose it is.
    let email = method_of(&world, admin, EMAIL).await?;
    let nobodys = new_rule(json!({"userEmailId": email}));
    assert_eq!(
        refusal(world.create(RULE, nobodys, &world.as_api_key()).await),
        "A notification rule must belong to a user. Sign in as the user this rule is for, or name the user the rule belongs to."
    );
    let hers = new_rule(json!({"userId": admin, "userEmailId": email}));
    world.create(RULE, hers, &world.as_api_key()).await?;
    Ok(())
}

/// A rule reaches its owner some way or says not to page them, whatever an update leaves of it.
#[tokio::test]
async fn a_rule_reaches_its_owner_or_says_not_to_page_them() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let linus = world.add_member("linus").await?;
    let as_linus = world.as_person(linus, "ProjectMember");
    let as_owner = world.as_owner();
    let email = method_of(&world, linus, EMAIL).await?;
    let webhook = method_of(&world, linus, METHODS[9]).await?;

    for (rule, sentence) in [
        (json!({}), REACHES_NOBODY),
        (json!({"isOptOut": false}), REACHES_NOBODY),
        (json!({"userEmailId": null}), REACHES_NOBODY),
        // The relation is what would be stored, and it names nobody.
        (
            json!({"userEmailId": email, "userEmail": {}}),
            REACHES_NOBODY,
        ),
        (
            json!({"isOptOut": true, "userEmailId": email}),
            OPTED_OUT_WITH_A_METHOD,
        ),
    ] {
        let created = world.create(RULE, new_rule(rule.clone()), &as_linus).await;
        assert_eq!(refusal(created), sentence, "{rule}");
    }
    let silent = new_rule(json!({"isOptOut": true}));
    let silent = world.create(RULE, silent, &as_linus).await?;
    // One rule may use several channels.
    let loud = new_rule(json!({"userEmailId": email, "userWebhookId": webhook}));
    let loud = world.create(RULE, loud, &as_linus).await?;

    let by_email = rule_of(&world, linus, json!({"userEmailId": email})).await?;
    for (rules, change, sentence) in [
        (
            vec![by_email],
            json!({"isOptOut": true}),
            OPTED_OUT_WITH_A_METHOD,
        ),
        (vec![by_email], json!({"userEmailId": null}), REACHES_NOBODY),
        (vec![silent], json!({"isOptOut": false}), REACHES_NOBODY),
        (
            vec![silent],
            json!({"userEmailId": email}),
            OPTED_OUT_WITH_A_METHOD,
        ),
        // Fine for one of the two rules, not for the other.
        (
            vec![loud, by_email],
            json!({"userEmailId": null}),
            REACHES_NOBODY,
        ),
        (
            vec![by_email, silent],
            json!({"isOptOut": true}),
            OPTED_OUT_WITH_A_METHOD,
        ),
    ] {
        let changed = world.update(RULE, &rules, change.clone(), &as_owner).await;
        assert_eq!(refusal(changed), sentence, "{change}");
    }
    let change = json!({"userEmailId": null});
    world.update(RULE, &[loud], change, &as_owner).await?;
    let change = json!({"userEmailId": null, "isOptOut": true});
    world.update(RULE, &[by_email], change, &as_owner).await?;
    let change = json!({"userEmailId": email, "isOptOut": false});
    world.update(RULE, &[silent], change, &as_owner).await?;
    assert_eq!(
        world
            .stored(RULE, "isOptOut", &[loud, by_email, silent])
            .await?,
        [json!(false), json!(true), json!(false)]
    );
    Ok(())
}

/// Two names of one method that are two ids are refused, once both are found to be its owner's.
#[tokio::test]
async fn a_rule_names_each_method_once() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let as_owner = world.as_owner();
    let first = method_of(&world, world.owner, EMAIL).await?;
    let second = method_of(&world, world.owner, EMAIL).await?;
    let rule = rule_of(&world, world.owner, json!({"userEmailId": first})).await?;
    let both = json!({"userEmailId": first, "userEmail": {"_id": second}});
    let sentence = format!("This notification rule names two different Email notification methods: userEmailId says {first} and userEmail says {second}. Send only one of them.");
    let created = world.create(RULE, new_rule(both.clone()), &as_owner).await;
    assert_eq!(refusal(created), sentence);
    let changed = world.update(RULE, &[rule], both, &as_owner).await;
    assert_eq!(refusal(changed), sentence);
    // One id in two cases is one id.
    let twice =
        json!({"userEmailId": first, "userEmail": {"_id": first.to_string().to_uppercase()}});
    let created = world.create(RULE, new_rule(twice), &as_owner).await?;
    let stored = world.stored(RULE, "userEmailId", &[created]).await?;
    assert_eq!(stored, [json!(first)]);
    Ok(())
}

/// Only a rule that pages a phone's app may repeat, whatever an update leaves of it.
#[tokio::test]
async fn only_a_push_repeats_until_somebody_acknowledges() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let as_owner = world.as_owner();
    let email = method_of(&world, world.owner, EMAIL).await?;
    let phone = method_of(&world, world.owner, PUSH).await?;
    let repeating = |method: Value| {
        let mut rule = new_rule(method);
        rule["userId"] = json!(world.owner);
        rule["repeatEveryMinutes"] = json!(5);
        rule
    };
    let created = world.create(RULE, repeating(json!({"userEmailId": email})), &as_owner);
    assert_eq!(refusal(created.await), ONLY_PUSH_REPEATS);
    let by_push = world.create(RULE, repeating(json!({"userPushId": phone})), &as_owner);
    let by_push = by_push.await?;
    let by_email = rule_of(&world, world.owner, json!({"userEmailId": email})).await?;

    for (rules, change) in [
        (vec![by_email], json!({"repeatEveryMinutes": 1})),
        (vec![by_push, by_email], json!({"repeatEveryMinutes": 1})),
        (
            vec![by_push],
            json!({"userPushId": null, "userEmailId": email}),
        ),
    ] {
        let changed = world.update(RULE, &rules, change.clone(), &as_owner).await;
        assert_eq!(refusal(changed), ONLY_PUSH_REPEATS, "{change}");
    }
    let change = json!({"repeatEveryMinutes": 30});
    world.update(RULE, &[by_push], change, &as_owner).await?;
    let change = json!({"userPushId": null, "userEmailId": email, "repeatEveryMinutes": 0});
    world.update(RULE, &[by_push], change, &as_owner).await?;
    // Turning repeating off is fine for any rule.
    let change = json!({"repeatEveryMinutes": 0});
    let changed = world
        .update(RULE, &[by_push, by_email], change, &as_owner)
        .await?;
    assert_eq!(changed, 2);
    Ok(())
}

/// The pages read an unknown level as the loudest and an unknown interval as never, so neither
/// is stored, whoever writes it.
#[tokio::test]
async fn a_rule_holds_values_the_pages_know() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let phone = method_of(&world, world.owner, PUSH).await?;
    let rule = rule_of(&world, world.owner, json!({"userPushId": phone})).await?;
    let level = "Push notification level must be one of: Critical, Standard.";
    let repeat = "Repeat every minutes must be one of: 0, 1, 2, 3, 5, 10, 15, 30.";
    for props in [world.as_owner(), InteractionProps::root()] {
        for (values, sentence) in [
            (json!({"pushNotificationLevel": "standard"}), level),
            (json!({"pushNotificationLevel": null}), level),
            (json!({"repeatEveryMinutes": 7}), repeat),
            (json!({"repeatEveryMinutes": "5"}), repeat),
            (json!({"repeatEveryMinutes": null}), repeat),
            (
                json!({"notifyAfterMinutes": -1}),
                "notifyAfterMinutes cannot be negative.",
            ),
        ] {
            let changed = world.update(RULE, &[rule], values.clone(), &props).await;
            assert_eq!(refusal(changed), sentence, "{values}");
            let mut created = new_rule(values.clone());
            created["userPushId"] = json!(phone);
            created["userId"] = json!(world.owner);
            created["projectId"] = json!(world.project);
            let created = world.create(RULE, created, &props).await;
            assert_eq!(refusal(created), sentence, "{values}");
        }
    }
    let values = json!({"pushNotificationLevel": "Standard", "repeatEveryMinutes": 15, "notifyAfterMinutes": 0});
    world
        .update(RULE, &[rule], values, &world.as_owner())
        .await?;
    Ok(())
}

/// A custom channel is nobody's own: any member's rule may use one that is there and is on.
#[tokio::test]
async fn a_rule_uses_a_custom_channel_that_is_on() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let as_owner = world.as_owner();
    let channel =
        json!({"name": "Pagers", "secret": "s", "transport": "Webhook", "isEnabled": true});
    let on = world.insert(CHANNEL, channel.clone()).await?;
    let mut off = channel;
    off["name"] = json!("Old pagers");
    off["isEnabled"] = json!(false);
    let off = world.insert(CHANNEL, off).await?;
    let email = method_of(&world, world.owner, EMAIL).await?;
    let rule = rule_of(&world, world.owner, json!({"userEmailId": email})).await?;
    let is_off = "Old pagers is turned off, so a notification rule cannot use it. Your administrator can turn it on in the Admin Dashboard.";
    let change = json!({"customNotificationChannelId": off});
    let changed = world.update(RULE, &[rule], change.clone(), &as_owner).await;
    assert_eq!(refusal(changed), is_off);
    let created = world.create(RULE, new_rule(change), &as_owner).await;
    assert_eq!(refusal(created), is_off);
    let missing = json!({"customNotificationChannelId": Uuid::new_v4()});
    let changed = refusal(world.update(RULE, &[rule], missing, &as_owner).await);
    assert!(changed.contains("does not exist"), "{changed}");
    let change = json!({"customNotificationChannelId": on});
    world.update(RULE, &[rule], change, &as_owner).await?;
    Ok(())
}

/// The audit log is told of each rule of somebody else's that a person changed, with what the
/// rule was, and of nothing else.
#[tokio::test]
async fn the_audit_log_is_told_of_changes_to_somebody_else_s_rules() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (admin, linus, ken) = (
        world.add_member("grace").await?,
        world.add_member("linus").await?,
        world.add_member("ken").await?,
    );
    let as_admin = world.as_person(admin, "ProjectAdmin");
    let mut rules = Vec::new();
    let mut emails = Vec::new();
    for person in [linus, linus, ken, admin] {
        let email = method_of(&world, person, EMAIL).await?;
        let rule = json!({"userEmailId": email, "notifyAfterMinutes": 5});
        rules.push(rule_of(&world, person, rule).await?);
        emails.push(email);
    }
    // Every entry is of a rule of this project, and names the administrator.
    let of_admin = |event: AuditEvent| {
        assert_eq!(event.table_name, RULE);
        assert_eq!(event.tenant_id, Some(world.project.to_string()));
        assert_eq!(event.user_id, Some(admin.to_string()));
        assert_eq!(event.actor_type, "User");
        assert_eq!(event.actor_id, Some(admin.to_string()));
        (event.operation, event.record_id)
    };
    let told = || {
        let updates = world.audit.updates().into_iter();
        updates
            .map(|update| {
                let (operation, rule) = of_admin(update.event);
                let (before, after) = (Value::Object(update.before), Value::Object(update.after));
                (operation, rule, before, after)
            })
            .collect::<Vec<_>>()
    };

    // A change that was refused is no change.
    let refused = json!({"userEmailId": null});
    let changed = world.update(RULE, &rules, refused, &as_admin).await;
    assert_eq!(refusal(changed), REACHES_NOBODY);
    assert!(told().is_empty());

    let change = json!({"notifyAfterMinutes": 10});
    world
        .update(RULE, &rules, change.clone(), &as_admin)
        .await?;
    let mut entries = told();
    entries.sort_by_key(|entry| rules.iter().position(|rule| rule.to_string() == entry.1));
    let expected: Vec<_> = rules[..3]
        .iter()
        .map(|rule| {
            let before = json!({"notifyAfterMinutes": 5});
            (
                "update".to_string(),
                rule.to_string(),
                before,
                change.clone(),
            )
        })
        .collect();
    assert_eq!(entries, expected);

    // The people themselves, OneUptime and an API key change rules without a word: they are
    // their own, or nobody can be named.
    let change = json!({"notifyAfterMinutes": 15});
    let as_linus = world.as_person(linus, "ProjectMember");
    let before = told().len();
    for (rule, props) in [
        (rules[0], as_linus.clone()),
        (rules[2], InteractionProps::root()),
        (rules[2], world.as_api_key()),
    ] {
        world.update(RULE, &[rule], change.clone(), &props).await?;
    }
    world.delete(RULE, &[rules[0]], &as_linus).await?;
    assert_eq!(told().len(), before);
    assert!(world.audit.deletes().is_empty());

    // A rule that is gone is all in its entry.
    world.delete(RULE, &rules[1..], &as_admin).await?;
    let deleted = world.audit.deletes().into_iter();
    let mut deleted: Vec<_> = deleted.map(|(event, was)| (of_admin(event), was)).collect();
    let place = |id: &String| rules.iter().position(|rule| rule.to_string() == *id);
    deleted.sort_by_key(|((_, rule), _)| place(rule));
    assert_eq!(deleted.len(), 2);
    let expected = [(1, linus, 10), (2, ken, 15)];
    for ((entry, was), (index, person, minutes)) in deleted.into_iter().zip(expected) {
        assert_eq!(entry, ("delete".to_string(), rules[index].to_string()));
        assert_eq!(was["userId"], json!(person));
        assert_eq!(was["ruleType"], json!(RULE_TYPE));
        assert_eq!(was["userEmailId"], json!(emails[index]));
        assert_eq!(was["notifyAfterMinutes"], json!(minutes));
    }

    // A new rule, which the audit log reads itself.
    let theirs = new_rule(json!({"userId": ken, "userEmailId": emails[2]}));
    let theirs = world.create(RULE, theirs, &as_admin).await?;
    let own = new_rule(json!({"userEmailId": emails[3]}));
    world.create(RULE, own, &as_admin).await?;
    let events = world.audit.events();
    let of_rules: Vec<_> = events
        .iter()
        .filter(|event| event.table_name == RULE && event.operation != "delete")
        .map(|event| (event.operation.as_str(), event.record_id.clone()))
        .collect();
    assert_eq!(of_rules, [("create", theirs.to_string())]);
    Ok(())
}

/// Whoever does not administer the project changes no rule but their own, and the audit log is
/// told of nothing.
#[tokio::test]
async fn a_member_changes_no_rule_but_their_own() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (linus, ken) = (
        world.add_member("linus").await?,
        world.add_member("ken").await?,
    );
    let as_ken = world.as_person(ken, "ProjectMember");
    let email = method_of(&world, linus, EMAIL).await?;
    let rule = rule_of(&world, linus, json!({"userEmailId": email})).await?;
    let change = json!({"notifyAfterMinutes": 60});
    let changed = world.update(RULE, &[rule], change, &as_ken).await;
    assert!(!matches!(changed, Ok(1..)), "{changed:?}");
    let deleted = world.delete(RULE, &[rule], &as_ken).await;
    assert!(!matches!(deleted, Ok(1..)), "{deleted:?}");
    assert_eq!(
        world.stored(RULE, "notifyAfterMinutes", &[rule]).await?,
        [json!(0)]
    );
    assert_eq!(world.audit.updates(), []);
    assert!(world.audit.deletes().is_empty());
    Ok(())
}

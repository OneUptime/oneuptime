//! A RUM application as the Dashboard and the API write it (Node's `RumApplicationService`), on
//! a real PostgreSQL: a new one sends product analytics events (#17171), its session replay and
//! product analytics settings are checked on every write and stored as the recorders read them
//! (#17172, #17862), and every server hears of a change of them at once (#17173, #20649).
//! The plan that opens a recording is the plan that makes one (#20436).

use crate::support::{refusal, TestResult, World};
use chrono::{Duration, Utc};
use ou_base_api::auth::AuthResolver;
use ou_base_api::{PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_billing::SubscriptionPlans;
use ou_cache::generations::{register_listener, GenerationBumpListener};
use ou_cache::{CacheBackend, PubSubBackend};
use ou_db_pg::InteractionProps;
use ou_model_hooks::cache_generations::CACHE_GENERATIONS_PUBSUB_CHANNEL;
use ou_model_hooks::rum_application::replay_gate::REPLAY_SETTINGS_NAMESPACE;
use ou_model_hooks::rum_application::replay_plan::{includes_replay, ReplayPlans};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::{Arc, Weak};
use uuid::Uuid;

const TABLE: &str = "RumApplication";
const PRODUCT_ANALYTICS: &str = "isProductAnalyticsEnabled";

/// An application of the world's project, with `setting` when there is one.
fn named(world: &World, name: &str, setting: Option<(&str, Value)>) -> Value {
    let mut row = json!({"projectId": world.project, "name": name, "appIdentifier": name});
    if let Some((column, value)) = setting {
        row[column] = value;
    }
    row
}

#[tokio::test]
async fn a_new_application_sends_product_analytics_events_unless_it_says_otherwise() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    for (number, (sent, stored)) in [
        (None, true),
        (Some(json!(null)), true),
        (Some(json!(true)), true),
        (Some(json!(false)), false),
    ]
    .into_iter()
    .enumerate()
    {
        let setting = sent.map(|sent| (PRODUCT_ANALYTICS, sent));
        let row = named(&world, &format!("shop-{number}"), setting);
        let id = world.create(TABLE, row, &owner).await?;
        // An update that does not name the switch leaves it.
        world
            .update(TABLE, &[id], json!({"description": "The shop"}), &owner)
            .await?;
        assert_eq!(
            world.stored(TABLE, PRODUCT_ANALYTICS, &[id]).await?,
            [json!(stored)]
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_setting_that_could_not_do_what_it_says_is_refused_on_create_and_on_update() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let shop = world
        .create(TABLE, named(&world, "shop", None), &owner)
        .await?;
    let before = world.row(TABLE, shop).await?;
    let paths: Vec<String> = (0..60).map(|n| format!("/page-{n}")).collect();
    let keys: Vec<String> = (0..120).map(|n| format!("key{n}")).collect();
    for (number, (column, sent, problem)) in [
        (
            "sessionReplayNeverRecordPages",
            json!(["checkout"]),
            "Never record these pages: \"checkout\" is not a page path. A page pattern starts with / (or with * to match the end of any path), such as /checkout/error.",
        ),
        (
            "sessionReplayNeverRecordPages",
            json!(paths),
            "Never record these pages can name at most 50 page paths. Use a * to name many pages with one path.",
        ),
        (
            "sessionReplayRecordOnlyPages",
            json!(["/x?y=1"]),
            "Record only these pages: \"/x?y=1\" is not a page path. Match the page's path only, without ? or #.",
        ),
        (
            "sessionReplayRecordOnlyPages",
            json!("/checkout"),
            "Record only these pages must be a list of page paths, such as [\"/checkout*\"].",
        ),
        (
            "sessionReplayReadableEventProperties",
            json!(keys),
            "Readable event properties can name at most 20 property keys.",
        ),
        (
            "sessionReplayFrustrationSignals",
            json!({"rageClick": {"clickCount": 1}}),
            "Rage clicks: the number of clicks must be a whole number from 3 to 10.",
        ),
        (
            "sessionReplayFrustrationSignals",
            json!({"customSignals": [{"name": "Pay", "trigger": "hover", "match": "x"}]}),
            "Custom signal \"Pay\": choose what it reacts to (click, tap, page, event or error).",
        ),
        (
            "productAnalyticsUserPropertyKeys",
            json!("plan"),
            "Product analytics user properties must be a list of trait keys.",
        ),
        (
            "productAnalyticsRetentionInMonths",
            json!(4),
            "Product analytics can be kept for 3, 6, 13 or 25 months. Choose one of these.",
        ),
        (
            "sessionReplayMaskSelectors",
            json!([".customer-name", "div["]),
            "Additional mask selectors: \"div[\" is not a CSS selector: \"[\" is not closed.",
        ),
        (
            "sessionReplayBlockSelectors",
            json!(".id-document"),
            "Block selectors must be a list of CSS selectors, such as [\"iframe.payment\", \".id-document\"].",
        ),
        (
            "sessionReplayMaskingMode",
            json!("maskAllText"),
            "Masking mode must be MaskSensitiveInputsOnly, MaskInputsOnly or MaskAllText, not \"maskAllText\".",
        ),
        (
            "sessionReplayConsentMode",
            json!("Required"),
            "Consent must be NotRequired or RequireExplicit, not \"Required\".",
        ),
        (
            "sessionReplayCaptureTrigger",
            json!("OnError"),
            "When to upload a recording must be Always or OnErrorOrFrustration, not \"OnError\".",
        ),
        (
            "sessionReplayAllowedOrigins",
            json!("https://app.example.com"),
            "Allowed origins must be a list of origins, such as [\"https://app.example.com\"].",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let row = named(&world, &format!("new-{number}"), Some((column, sent.clone())));
        let created = world.create(TABLE, row, &owner).await;
        assert_eq!(refusal(created), problem, "{column} on create");
        let updated = world
            .update(TABLE, &[shop], json!({ column: sent }), &owner)
            .await;
        assert_eq!(refusal(updated), problem, "{column} on update");
    }
    assert_eq!(world.row(TABLE, shop).await?, before);
    Ok(())
}

#[tokio::test]
async fn settings_are_stored_as_the_recorders_read_them_and_cleared_to_their_defaults() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let sent = [
        (
            "sessionReplayNeverRecordPages",
            json!([" /admin* ", "/admin*"]),
        ),
        (
            "sessionReplayRecordOnlyPages",
            json!(["/checkout*", " /cart"]),
        ),
        (
            "sessionReplayReadableEventProperties",
            json!([" step ", "step", ""]),
        ),
        (
            "productAnalyticsUserPropertyKeys",
            json!([" plan ", "Plan", 7]),
        ),
        ("productAnalyticsRetentionInMonths", json!(25)),
        (
            "sessionReplayFrustrationSignals",
            json!({"customSignals": [{"id": "a", "name": " Paid ", "trigger": "event", "match": " paid "}]}),
        ),
        (
            "sessionReplayMaskSelectors",
            json!([" .customer-name", ".customer-name", ""]),
        ),
        ("sessionReplayBlockSelectors", json!("[\"#id-document\"]")),
        ("sessionReplayMaskingMode", json!("MaskAllText")),
        ("sessionReplayConsentMode", json!("RequireExplicit")),
        ("sessionReplayCaptureTrigger", json!("OnErrorOrFrustration")),
        (
            "sessionReplayAllowedOrigins",
            json!(["https://app.example.com "]),
        ),
    ];
    let settings = [
        json!(["/admin*"]),
        json!(["/checkout*", "/cart"]),
        json!(["step"]),
        json!(["plan"]),
        json!(25),
        json!({
            "rageClick": {"isEnabled": true, "clickCount": 3, "windowMs": 1000, "radiusPx": 30, "ignoreSelectors": []},
            "deadClick": {"isEnabled": true, "timeoutMs": 3000, "ignoreSelectors": []},
            "errorClick": {"isEnabled": true, "windowMs": 1000},
            "refreshRage": {"isEnabled": true, "reloadCount": 3, "windowSeconds": 60},
            "customSignals": [
                {"id": "a", "name": "Paid", "trigger": "event", "match": "paid", "isFrustration": true, "isEnabled": true},
            ],
        }),
        json!([".customer-name"]),
        json!(["#id-document"]),
        json!("MaskAllText"),
        json!("RequireExplicit"),
        json!("OnErrorOrFrustration"),
        json!(["https://app.example.com"]),
    ];
    let mut row = named(&world, "new", None);
    let mut all = json!({});
    for (column, value) in &sent {
        row[*column] = value.clone();
        all[*column] = value.clone();
    }
    let created = world.create(TABLE, row, &owner).await?;
    let updated = world
        .create(TABLE, named(&world, "older", None), &owner)
        .await?;
    world.update(TABLE, &[updated], all, &owner).await?;
    for ((column, _), stored) in sent.iter().zip(&settings) {
        assert_eq!(
            world.stored(TABLE, column, &[created, updated]).await?,
            [stored.clone(), stored.clone()],
            "{column}"
        );
    }

    let defaults = [
        json!([]),
        json!([]),
        json!([]),
        json!([]),
        json!(13),
        json!(null),
        json!([]),
        json!([]),
        json!("MaskSensitiveInputsOnly"),
        json!("NotRequired"),
        json!("Always"),
        json!([]),
    ];
    let mut row = named(&world, "cleared", None);
    for (column, _) in &sent {
        row[*column] = json!(null);
    }
    let cleared = world.create(TABLE, row, &owner).await?;
    for ((column, _), default) in sent.iter().zip(&defaults) {
        world
            .update(TABLE, &[created], json!({ *column: null }), &owner)
            .await?;
        assert_eq!(
            world.stored(TABLE, column, &[created, cleared]).await?,
            [default.clone(), default.clone()],
            "{column}"
        );
    }
    Ok(())
}

/// The applications a Rust server left switched off are switched on once, and only those.
#[tokio::test]
async fn applications_made_with_the_switch_off_get_it_on_at_the_upgrade() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    // The database came from a Node server a day ago.
    let first_start = Utc::now() - Duration::days(1);
    sqlx::query(
        r#"INSERT INTO public.ou_schema_migrations ("name", "timestamp", "appliedAt") VALUES ('First', 1, $1)"#,
    )
    .bind(first_start)
    .execute(&world.pool)
    .await?;
    let since = first_start + Duration::hours(1);
    let mut expected: Vec<(Uuid, Value)> = Vec::new();
    for (name, made_by, made_at, version, is_on) in [
        ("found", "System", since, 1, true),
        ("added", "User", since, 1, true),
        ("saved-since", "User", since, 2, false),
        ("terraform", "APIKey", since, 1, false),
        (
            "of-node",
            "System",
            first_start - Duration::hours(1),
            1,
            false,
        ),
    ] {
        let row = named(&world, name, Some((PRODUCT_ANALYTICS, json!(false))));
        let id = world.insert(TABLE, row).await?;
        sqlx::query(
            r#"UPDATE "RumApplication" SET "createdByActorType" = $2, "createdAt" = $3, "version" = $4
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(made_by)
        .bind(made_at)
        .bind(version)
        .execute(&world.pool)
        .await?;
        expected.push((id, json!(is_on)));
    }
    let migration = include_str!(
        "../../../ou-db-pg/migrations/1809358100000-NewRumApplicationsSendProductAnalyticsEvents.sql"
    );
    sqlx::raw_sql(migration).execute(&world.pool).await?;
    let (ids, expected): (Vec<Uuid>, Vec<Value>) = expected.into_iter().unzip();
    assert_eq!(
        world.stored(TABLE, PRODUCT_ANALYTICS, &ids).await?,
        expected
    );
    Ok(())
}

/// What this server was told of: the projects whose session replay settings changed, each with
/// their new generation.
#[derive(Default)]
struct Told(Mutex<Vec<(String, String)>>);

impl GenerationBumpListener for Told {
    fn namespace(&self) -> &str {
        REPLAY_SETTINGS_NAMESPACE
    }

    fn apply_remote_bump(&self, project: &str, generation: &str) {
        let told = (project.to_string(), generation.to_string());
        self.0.lock().push(told);
    }

    fn clear_shared(&self) {}
}

/// Every change of what an application records or counts, its deletion and the project's own
/// switch start one new generation of the project's settings, and no other write does. This
/// server hears of it, the others are told, and one that does not listen reads it.
#[tokio::test]
async fn every_server_learns_of_a_change_of_the_replay_settings() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (owner, root) = (world.as_owner(), InteractionProps::root());
    let mut applications = Vec::new();
    for name in ["shop", "admin"] {
        let row = named(&world, name, None);
        applications.push(world.create(TABLE, row, &owner).await?);
    }
    let [shop, admin] = applications[..] else {
        return Err("two applications".into());
    };
    let told = Arc::new(Told::default());
    let listener: Weak<dyn GenerationBumpListener> = Arc::<Told>::downgrade(&told);
    register_listener(listener);
    let mut announced = world
        .cache
        .subscribe(CACHE_GENERATIONS_PUBSUB_CHANNEL)
        .await?;
    let project_id = world.project.to_string();
    let key = format!("{REPLAY_SETTINGS_NAMESPACE}-{project_id}");
    // The generations of this project that this server heard of, the newest last.
    let heard = || -> Vec<String> {
        let told = told.0.lock();
        let of_project = told.iter().filter(|(project, _)| *project == project_id);
        of_project
            .map(|(_, generation)| generation.clone())
            .collect()
    };

    let application = |data: Value| (TABLE, shop, data);
    let project = |data: Value| ("Project", world.project, data);
    for ((table, id, data), props, is_new) in [
        (
            application(json!({"isSessionReplayEnabled": false})),
            &owner,
            true,
        ),
        (
            application(json!({"description": "The shop"})),
            &owner,
            false,
        ),
        (
            application(json!({"isSessionReplayEnabled": true})),
            &owner,
            true,
        ),
        // Written by OneUptime itself, which names no project.
        (
            application(json!({"sessionReplayMaskingMode": "MaskAllText"})),
            &root,
            true,
        ),
        (
            application(json!({"isProductAnalyticsEnabled": false})),
            &owner,
            true,
        ),
        (
            application(json!({"productAnalyticsUserPropertyKeys": ["plan"]})),
            &owner,
            true,
        ),
        (
            project(json!({"isSessionReplayAllowed": false})),
            &owner,
            true,
        ),
        (project(json!({"name": "Acme shops"})), &owner, false),
        (
            project(json!({"isSessionReplayAllowed": true})),
            &owner,
            true,
        ),
    ] {
        let before = heard();
        world.update(table, &[id], data.clone(), props).await?;
        let after = heard();
        assert_eq!(after.len(), before.len() + usize::from(is_new), "{data}");
        assert_eq!(
            world.cache.get(&key).await?.as_ref(),
            after.last(),
            "{data}"
        );
    }
    for (application, props) in [(admin, &owner), (shop, &root)] {
        let before = heard().len();
        world.delete(TABLE, &[application], props).await?;
        let after = heard();
        assert_eq!(after.len(), before + 1);
        assert_eq!(world.cache.get(&key).await?.as_ref(), after.last());
    }

    // The other servers are told what this one heard.
    let expected = heard();
    let others = async {
        let mut others = Vec::new();
        while others.len() < expected.len() {
            let message = announced.recv().await?;
            let message: Value = serde_json::from_str(&message).ok()?;
            if message[0] == REPLAY_SETTINGS_NAMESPACE && message[1] == project_id.as_str() {
                others.push(message[2].as_str()?.to_string());
            }
        }
        Some(others)
    };
    let limit = std::time::Duration::from_secs(10);
    let others = tokio::time::timeout(limit, others).await?;
    assert_eq!(others, Some(expected));
    Ok(())
}

/// Whose sessions are recorded, and billed, is told by the price of their project's plan; who may
/// open the recordings by the plan each request is held to. Both say the same of every price.
#[tokio::test]
async fn a_project_records_on_the_plans_that_open_its_recordings() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let env = [
        (
            "SUBSCRIPTION_PLAN_1",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_2",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_3",
            "Scale,price_scale_m,price_scale_y,99,990,3,14",
        ),
        (
            "SUBSCRIPTION_PLAN_4",
            "Enterprise,price_ent_m,price_ent_y,-1,-1,4,14",
        ),
    ]
    .map(|(name, value)| (name.to_string(), value.to_string()));
    let recorded = ReplayPlans::sold(SubscriptionPlans::from_env(env.clone()));
    let requests = PgAuthResolver::with_signing_key(
        world.pool.clone(),
        PgAuthSettings {
            encryption_secret: None,
            previous_encryption_secret: None,
            billing_enabled: true,
            subscription_plans: SubscriptionPlan::from_env(env),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        String::new(),
    );
    let project = world.project.to_string();
    for (price, opens) in [
        (Some("price_free_m"), false),
        (Some("price_free_y"), false),
        (Some("price_growth_m"), true),
        (Some("price_growth_y"), true),
        (Some("price_scale_m"), true),
        (Some("price_scale_y"), true),
        (Some("price_ent_m"), true),
        (Some("price_ent_y"), true),
        (Some("price_no_longer_sold"), false),
        (Some(""), false),
        (None, false),
    ] {
        sqlx::query(r#"UPDATE "Project" SET "paymentProviderPlanId" = $1 WHERE _id = $2"#)
            .bind(price)
            .bind(world.project)
            .execute(&world.pool)
            .await?;
        requests.forget_current_plan(&project).await;
        // A request is refused when the plan cannot be told.
        let plan = requests.get_current_plan(&project).await.ok().flatten();
        assert_eq!(
            includes_replay(plan.map(|plan| plan.plan)),
            opens,
            "{price:?}"
        );
        assert_eq!(recorded.include_replay(price), opens, "{price:?}");
        assert!(ReplayPlans::default().include_replay(price));
    }
    Ok(())
}

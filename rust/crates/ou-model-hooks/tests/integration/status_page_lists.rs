//! What is on a status page (#16819): a resource shows one thing and a page shows each thing
//! once, a person deletes one resource or group at a time, and a subscription names resources of
//! its own page - judged for every row a write reaches, and written to those rows only.

use super::support::{refusal, TestResult, World};
use serde_json::{json, Value};
use uuid::Uuid;

const RESOURCE: &str = "StatusPageResource";
const GROUP: &str = "StatusPageGroup";
const SUBSCRIBER: &str = "StatusPageSubscriber";

const SHOWN_TWICE: &str = "This monitor is already added to this status page. A monitor can only be added once so it is not shown twice to your customers.";
const LEFT_WITH_NEITHER: &str = "A status page resource needs a monitor or a monitor group to show, and this change leaves it with neither. Send the monitor or the monitor group it shows in the same change.";

/// Two status pages of a project, and what they can show.
struct Pages {
    world: World,
    first: Uuid,
    second: Uuid,
    monitors: [Uuid; 3],
    monitor_group: Uuid,
}

impl Pages {
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let operational = json!({"name": "Operational", "slug": "operational", "color": "#22c55e", "priority": 1, "isOperationalState": true});
        let status = world.insert("MonitorStatus", operational).await?;
        let monitor = |name: &str| json!({"name": name, "slug": name, "monitorType": "Manual", "currentMonitorStatusId": status});
        let monitors = [
            world.insert("Monitor", monitor("api")).await?,
            world.insert("Monitor", monitor("checkout")).await?,
            world.insert("Monitor", monitor("search")).await?,
        ];
        let page = |name: &str| json!({"name": name, "slug": name});
        Ok(Some(Self {
            first: world.insert("StatusPage", page("first")).await?,
            second: world.insert("StatusPage", page("second")).await?,
            monitor_group: world.insert("MonitorGroup", page("shops")).await?,
            monitors,
            world,
        }))
    }

    /// A resource of `page` that shows the monitor or the monitor group `shown`, as it is
    /// stored: nothing is checked.
    async fn resource(&self, page: Uuid, column: &str, shown: Uuid) -> TestResult<Uuid> {
        let mut resource = json!({"statusPageId": page, "displayName": "Shown", "order": 1});
        resource[column] = json!(shown);
        self.world.insert(RESOURCE, resource).await
    }

    /// What each of `resources` shows: its monitor and its monitor group.
    async fn shown(&self, resources: &[Uuid]) -> TestResult<Vec<(Value, Value)>> {
        let monitors = self.world.stored(RESOURCE, "monitorId", resources).await?;
        let groups = self
            .world
            .stored(RESOURCE, "monitorGroupId", resources)
            .await?;
        Ok(monitors.into_iter().zip(groups).collect())
    }
}

#[tokio::test]
async fn a_page_shows_each_monitor_once_whatever_an_update_points_at_it() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::new().await?);
    let (world, owner) = (&pages.world, pages.world.as_owner());
    let [api, checkout, search] = pages.monitors;
    let shows_api = pages.resource(pages.first, "monitorId", api).await?;
    let shows_checkout = pages.resource(pages.first, "monitorId", checkout).await?;
    let elsewhere = pages.resource(pages.second, "monitorId", checkout).await?;

    // Pointed at a monitor another resource of the page shows.
    let at_checkout = json!({"monitor": {"_id": checkout}});
    let given = world
        .update(RESOURCE, &[shows_api], at_checkout, &owner)
        .await;
    assert_eq!(refusal(given), SHOWN_TWICE);
    // One update that points two resources of a page at one monitor shows it twice.
    let at_search = || json!({"monitorId": search});
    let both = [shows_api, shows_checkout];
    let given = world.update(RESOURCE, &both, at_search(), &owner).await;
    assert_eq!(refusal(given), SHOWN_TWICE);
    assert_eq!(
        world.stored(RESOURCE, "monitorId", &both).await?,
        [json!(api), json!(checkout)]
    );
    // Two resources of two pages show it once on each.
    let one_of_each = [shows_api, elsewhere];
    let given = world
        .update(RESOURCE, &one_of_each, at_search(), &owner)
        .await?;
    assert_eq!(given, 2);
    assert_eq!(
        world.stored(RESOURCE, "monitorId", &one_of_each).await?,
        [json!(search), json!(search)]
    );

    // A page that shows a monitor twice from before that was refused: the dashboard's form
    // sends the monitor back on every save, and both rows can still be edited.
    let twice = pages.resource(pages.first, "monitorId", search).await?;
    let renamed = json!({"displayName": "Search", "monitorId": search.to_string().to_uppercase()});
    world.update(RESOURCE, &[twice], renamed, &owner).await?;
    assert_eq!(
        world.stored(RESOURCE, "displayName", &[twice]).await?,
        [json!("Search")]
    );

    // A new resource is held to the same.
    let again = json!({"statusPageId": pages.first, "monitorId": checkout, "displayName": "Again"});
    assert_eq!(
        refusal(world.create(RESOURCE, again, &owner).await),
        SHOWN_TWICE
    );
    let group = |page: Uuid| json!({"statusPage": {"_id": page}, "monitorGroup": {"_id": pages.monitor_group}, "displayName": "Shops"});
    world.create(RESOURCE, group(pages.first), &owner).await?;
    world.create(RESOURCE, group(pages.second), &owner).await?;
    assert_eq!(
        refusal(world.create(RESOURCE, group(pages.first), &owner).await),
        "This monitor group is already added to this status page. A monitor group can only be added once so it is not shown twice to your customers."
    );
    Ok(())
}

#[tokio::test]
async fn a_resource_shows_one_thing_and_is_never_left_with_none() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::new().await?);
    let (world, owner) = (&pages.world, pages.world.as_owner());
    let [api, checkout, _] = pages.monitors;
    let shops = pages.monitor_group;
    let of_monitor = pages.resource(pages.first, "monitorId", api).await?;
    let of_group = pages.resource(pages.first, "monitorGroupId", shops).await?;
    let both_kinds = [of_monitor, of_group];
    let stored = [(json!(api), Value::Null), (Value::Null, json!(shops))];

    let not_both =
        "A status page resource shows a monitor or a monitor group, not both. Send one of them.";
    for (ids, data, refused) in [
        // Which of the two a clear leaves with nothing only the rows say, each for itself.
        (
            &both_kinds[..1],
            json!({"monitorId": null}),
            LEFT_WITH_NEITHER,
        ),
        (
            &both_kinds[1..],
            json!({"monitorGroup": null}),
            LEFT_WITH_NEITHER,
        ),
        (
            &both_kinds[..],
            json!({"monitorId": null}),
            LEFT_WITH_NEITHER,
        ),
        (
            &both_kinds[..],
            json!({"monitorId": null, "monitorGroupId": null}),
            LEFT_WITH_NEITHER,
        ),
        (
            &both_kinds[..1],
            json!({"monitorId": checkout, "monitorGroupId": shops}),
            not_both,
        ),
    ] {
        let given = world.update(RESOURCE, ids, data.clone(), &owner).await;
        assert_eq!(refusal(given), refused, "{data}");
        // OneUptime's own writes are held to it too.
        let root = ou_db_pg::InteractionProps::root();
        let given = world.update(RESOURCE, ids, data.clone(), &root).await;
        assert_eq!(refusal(given), refused, "{data} by OneUptime");
    }
    assert_eq!(pages.shown(&both_kinds).await?, stored);

    // Clearing what a resource never had changes nothing.
    let no_group = json!({"monitorGroupId": null, "displayName": "API"});
    world
        .update(RESOURCE, &both_kinds[..1], no_group, &owner)
        .await?;
    // Pointed at the other kind it shows that instead.
    world
        .update(
            RESOURCE,
            &both_kinds[1..],
            json!({"monitorId": checkout}),
            &owner,
        )
        .await?;
    assert_eq!(
        pages.shown(&both_kinds).await?,
        [(json!(api), Value::Null), (json!(checkout), Value::Null)]
    );

    for (data, refused) in [
        (json!({"statusPageId": pages.first}), "A status page resource needs a monitor or a monitor group to show, and this one has neither. Send the monitor or the monitor group it shows."),
        (json!({"statusPageId": pages.first, "monitorId": api, "monitorGroupId": shops}), not_both),
        (json!({"monitorId": api}), "Pick the status page to add this resource to."),
        (json!({"statusPageId": pages.first, "monitorId": api, "monitor": {"_id": checkout}}), "Conflicting Monitor references were provided. monitorId and monitor are names for the same field and must hold the same value: send only one of them, or the same id in each."),
    ] {
        let mut data = data;
        data["displayName"] = json!("New");
        let given = world.create(RESOURCE, data.clone(), &owner).await;
        assert_eq!(refusal(given), refused, "{data}");
    }
    Ok(())
}

#[tokio::test]
async fn a_person_deletes_one_resource_or_group_at_a_time() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::new().await?);
    let (world, owner) = (&pages.world, pages.world.as_owner());
    let [api, checkout, search] = pages.monitors;
    let resources = [
        pages.resource(pages.first, "monitorId", api).await?,
        pages.resource(pages.first, "monitorId", checkout).await?,
        pages.resource(pages.first, "monitorId", search).await?,
    ];
    let group =
        |name: &str| json!({"statusPageId": pages.first, "name": name, "slug": name, "order": 1});
    let groups = [
        world.insert(GROUP, group("europe")).await?,
        world.insert(GROUP, group("asia")).await?,
        world.insert(GROUP, group("africa")).await?,
    ];
    for (table, rows, refused) in [
        (
            RESOURCE,
            &resources,
            "Delete one status page resource at a time.",
        ),
        (GROUP, &groups, "Delete one status page group at a time."),
    ] {
        let given = world.delete(table, rows, &owner).await;
        assert_eq!(refusal(given), refused);
        assert_eq!(world.delete(table, &rows[..1], &owner).await?, 1);
        // OneUptime deletes as many as it has to.
        let root = ou_db_pg::InteractionProps::root();
        assert_eq!(world.delete(table, rows, &root).await?, 2);
    }
    Ok(())
}

#[tokio::test]
async fn groups_moved_by_one_update_are_each_held_to_their_own_page() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::new().await?);
    let (world, owner) = (&pages.world, pages.world.as_owner());
    let group = |page: Uuid, name: &str, order: i32| json!({"statusPageId": page, "name": name, "slug": name, "order": order});
    let parent = world.insert(GROUP, group(pages.first, "europe", 1)).await?;
    // The newer one comes first in the lists too, so an update reads it first either way.
    let other_page = world.insert(GROUP, group(pages.second, "japan", 3)).await?;
    let same_page = world.insert(GROUP, group(pages.first, "france", 2)).await?;

    let under_parent = || json!({"parentStatusPageGroup": {"_id": parent}});
    let both = [same_page, other_page];
    let given = world.update(GROUP, &both, under_parent(), &owner).await;
    assert_eq!(
        refusal(given),
        "Parent group must belong to the same status page."
    );
    let parents = world
        .stored(GROUP, "parentStatusPageGroupId", &both)
        .await?;
    assert_eq!(parents, [Value::Null, Value::Null]);
    // An update of the first of them alone is not held to what the other would be refused for.
    let moved = world.update_first(GROUP, &both, under_parent()).await?;
    assert_eq!(moved, 1);
    let parents = world
        .stored(GROUP, "parentStatusPageGroupId", &both)
        .await?;
    assert_eq!(parents, [json!(parent), Value::Null]);
    world
        .update(GROUP, &both[..1], under_parent(), &owner)
        .await?;
    let given = world
        .update(
            GROUP,
            &[parent],
            json!({"parentStatusPageGroupId": same_page}),
            &owner,
        )
        .await;
    assert_eq!(
        refusal(given),
        "This group cannot be nested under one of its own sub groups."
    );
    Ok(())
}

#[tokio::test]
async fn a_subscription_names_resources_of_its_own_page() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::new().await?);
    let (world, owner) = (&pages.world, pages.world.as_owner());
    let [api, checkout, search] = pages.monitors;
    let api_of_first = pages.resource(pages.first, "monitorId", api).await?;
    let checkout_of_first = pages.resource(pages.first, "monitorId", checkout).await?;
    let search_of_second = pages.resource(pages.second, "monitorId", search).await?;
    let refused = |ids: &[Uuid]| {
        let named: Vec<String> = ids
            .iter()
            .map(|id| format!("Subscribed to Resources \"{id}\""))
            .collect();
        format!(
            "This status page subscriber references records that are not in this project: {}. Please pick values from this project and try again.",
            named.join(", ")
        )
    };
    let subscriber = |page: Uuid, email: &str, resources: &[Uuid]| json!({"statusPageId": page, "subscriberEmail": email, "isSubscribedToAllResources": false, "statusPageResources": resources});

    let first = subscriber(pages.first, "ana@example.com", &[api_of_first]);
    let first = world.create(SUBSCRIBER, first, &owner).await?;
    let second = subscriber(pages.second, "ben@example.com", &[search_of_second]);
    let second = world.create(SUBSCRIBER, second, &owner).await?;
    let strays = [search_of_second, api_of_first];
    let given = subscriber(pages.first, "cai@example.com", &strays);
    assert_eq!(
        refusal(world.create(SUBSCRIBER, given, &owner).await),
        refused(&strays[..1])
    );

    // One update of two subscribers: what one of them holds, the other would be given.
    let given = world
        .update(
            SUBSCRIBER,
            &[first, second],
            json!({"statusPageResources": strays}),
            &owner,
        )
        .await;
    assert_eq!(refusal(given), refused(&strays));

    // The dashboard sends the whole list back on every save. A resource that has left the page
    // since stays in it, and only what is new must be the page's.
    let moved = json!({"statusPageId": pages.second});
    world
        .update(
            RESOURCE,
            &[api_of_first],
            moved,
            &ou_db_pg::InteractionProps::root_no_hooks(),
        )
        .await?;
    let kept = json!({"statusPageResources": [{"_id": api_of_first}, {"_id": checkout_of_first}]});
    world.update(SUBSCRIBER, &[first], kept, &owner).await?;
    let held: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "statusPageResourceId" FROM "StatusPageSubscriberStatusPageResource"
           WHERE "statusPageSubscriberId" = $1 ORDER BY "statusPageResourceId""#,
    )
    .bind(first)
    .fetch_all(&world.pool)
    .await?;
    let mut expected = vec![api_of_first, checkout_of_first];
    expected.sort();
    assert_eq!(held, expected);
    Ok(())
}

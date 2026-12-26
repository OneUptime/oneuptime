//! Whoever subscribed to a whole group of a status page hears of what is added to it later
//! (`GroupSubscribersHooks`).

use crate::support::{TestResult, World};
use serde_json::json;
use uuid::Uuid;

const RESOURCE: &str = "StatusPageResource";

/// A status page, and what its resources show.
struct Page {
    world: World,
    id: Uuid,
}

impl Page {
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let page = json!({ "name": "Status", "slug": "status" });
        let id = world.insert("StatusPage", page).await?;
        Ok(Some(Self { world, id }))
    }

    async fn group(&self, name: &str) -> TestResult<Uuid> {
        let group = json!({ "statusPageId": self.id, "name": name, "slug": name, "order": 1 });
        self.world.insert("StatusPageGroup", group).await
    }

    /// Somebody adds a resource to the page.
    async fn add(&self, name: &str, group: Option<Uuid>) -> TestResult<Uuid> {
        let shown = json!({ "name": name, "slug": name });
        let shown = self.world.insert("MonitorGroup", shown).await?;
        let resource = json!({
            "statusPageId": self.id, "statusPageGroupId": group, "monitorGroupId": shown,
            "displayName": name,
        });
        let owner = self.world.as_owner();
        Ok(self.world.create(RESOURCE, resource, &owner).await?)
    }

    /// Everything on the page has been there for a day.
    async fn a_day_later(&self) -> TestResult {
        sqlx::query(
            r#"UPDATE "StatusPageResource" SET "createdAt" = "createdAt" - interval '1 day'"#,
        )
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    /// Somebody who picked these resources, or all of them.
    async fn subscriber(&self, name: &str, picked: Option<&[Uuid]>) -> TestResult<Uuid> {
        let subscriber = json!({
            "statusPageId": self.id, "subscriberEmail": format!("{name}@example.com"),
            "isSubscribedToAllResources": picked.is_none(), "isSubscriptionConfirmed": true,
        });
        let id = self
            .world
            .insert("StatusPageSubscriber", subscriber)
            .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriberStatusPageResource"
                   ("statusPageSubscriberId", "statusPageResourceId")
               SELECT $1, unnest($2::uuid[])"#,
        )
        .bind(id)
        .bind(picked.unwrap_or_default())
        .execute(&self.world.pool)
        .await?;
        Ok(id)
    }

    /// The names of the resources a subscriber hears of, in alphabetical order.
    async fn heard_by(&self, subscriber: Uuid) -> TestResult<Vec<String>> {
        let names = sqlx::query_scalar(
            r#"SELECT resource."displayName"::text
               FROM "StatusPageSubscriberStatusPageResource" picked
               JOIN "StatusPageResource" resource ON resource."_id" = picked."statusPageResourceId"
               WHERE picked."statusPageSubscriberId" = $1
               ORDER BY 1"#,
        )
        .bind(subscriber)
        .fetch_all(&self.world.pool)
        .await?;
        Ok(names)
    }
}

/// Who has every resource of the group gets the ones added to it, one after another or several at
/// once. Who left one out, or picked something else, keeps what they picked.
#[tokio::test]
async fn who_picked_a_whole_group_gets_what_is_added_to_it() -> TestResult {
    let page = ou_testkit::or_skip!(Page::new().await?);
    let group = page.group("api").await?;
    let (orders, payments) = (
        page.add("Orders", Some(group)).await?,
        page.add("Payments", Some(group)).await?,
    );
    let website = page.add("Website", None).await?;
    page.a_day_later().await?;
    let whole = page
        .subscriber("whole", Some(&[orders, payments, website]))
        .await?;
    let part = page.subscriber("part", Some(&[orders])).await?;
    let other = page.subscriber("other", Some(&[website])).await?;
    let all = page.subscriber("all", None).await?;

    page.add("Refunds", Some(group)).await?;
    page.add("Search", Some(group)).await?;
    // In no group: nobody ticked one that it is in.
    page.add("Blog", None).await?;
    page.a_day_later().await?;
    page.add("Tax", Some(group)).await?;

    assert_eq!(
        page.heard_by(whole).await?,
        ["Orders", "Payments", "Refunds", "Search", "Tax", "Website"]
    );
    assert_eq!(page.heard_by(part).await?, ["Orders"]);
    assert_eq!(page.heard_by(other).await?, ["Website"]);
    // Subscribed to all resources: told of each without a list.
    assert_eq!(page.heard_by(all).await?, [""; 0]);
    Ok(())
}

/// A resource that is moved to a group is new there. One that is only saved again is not: somebody
/// may have left it out.
#[tokio::test]
async fn a_resource_that_is_moved_to_a_group_is_added_to_it() -> TestResult {
    let page = ou_testkit::or_skip!(Page::new().await?);
    let (api, web) = (page.group("api").await?, page.group("web").await?);
    let orders = page.add("Orders", Some(api)).await?;
    let blog = page.add("Blog", Some(web)).await?;
    let search = page.add("Search", Some(web)).await?;
    page.a_day_later().await?;
    let of_api = page.subscriber("api", Some(&[orders])).await?;
    let of_blog = page.subscriber("blog", Some(&[blog])).await?;

    let owner = page.world.as_owner();
    let saved = json!({ "statusPageGroupId": web, "displayName": "Site search" });
    page.world
        .update(RESOURCE, &[search], saved, &owner)
        .await?;
    assert_eq!(page.heard_by(of_blog).await?, ["Blog"]);

    let moved = json!({ "statusPageGroupId": api });
    page.world
        .update(RESOURCE, &[search], moved, &owner)
        .await?;
    assert_eq!(page.heard_by(of_api).await?, ["Orders", "Site search"]);
    assert_eq!(page.heard_by(of_blog).await?, ["Blog"]);
    Ok(())
}

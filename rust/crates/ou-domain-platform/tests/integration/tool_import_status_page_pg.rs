//! A status page that came over keeps up with the tool (#18644): who comes over later follows the
//! parts they chose, and what was added to the tool's page since is put on it.

use ou_domain_platform::tool_import::types::{
    ImportedMonitor, ImportedStatusPage, ImportedStatusPageGroup, ImportedStatusPageResource,
    ImportedStatusPageSubscriber, NoteCode, ToolImportAction, ToolImportNote, ToolImportOutcome,
    ToolImportPlan, ToolImportPlanItem, ToolImportReport, ToolImportResourceKind as Kind,
    ToolImportSnapshot, ToolImportSource,
};
use sqlx::PgPool;

use crate::tool_import_world::{
    has_note_code, key, reported_item, strings, ImportWorld, TestResult,
};

/// The page's parts in their order, each behind the group it is in.
const PARTS: &str = r#"
    SELECT COALESCE(g."name" || ' / ', '') || r."displayName" FROM "StatusPageResource" r
      LEFT JOIN "StatusPageGroup" g ON g."_id" = r."statusPageGroupId"
     WHERE r."deletedAt" IS NULL ORDER BY r."order""#;

/// Who gets the page's updates, and what about.
const FOLLOWERS: &str = r#"
    SELECT s."subscriberEmail" || ': ' || CASE WHEN s."isSubscribedToAllResources" THEN 'the page'
             ELSE (SELECT string_agg(r."displayName", ', ' ORDER BY r."displayName")
                     FROM "StatusPageSubscriberStatusPageResource" f
                     JOIN "StatusPageResource" r ON r."_id" = f."statusPageResourceId"
                    WHERE f."statusPageSubscriberId" = s."_id") END
      FROM "StatusPageSubscriber" s WHERE s."deletedAt" IS NULL ORDER BY 1"#;

async fn read(pool: &PgPool, query: &'static str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(query).fetch_all(pool).await
}

/// What Statuspage has: the page "acme" with `parts`, such as `Web / Shop` or `Docs`, each of
/// them a component whose id is its name.
pub(crate) fn acme(parts: &[&str]) -> ToolImportSnapshot {
    let mut snapshot = ToolImportSnapshot::empty(
        ToolImportSource::AtlassianStatuspage,
        "2026-01-05T09:00:00.000Z".to_string(),
    );
    let mut page = ImportedStatusPage {
        source_id: "acme".to_string(),
        name: "Acme Status".to_string(),
        description: None,
        page_title: None,
        page_description: None,
        is_public: true,
        history_days: None,
        allows_email_subscribers: Some(true),
        allows_subscribers_to_choose_resources: None,
        is_hidden_from_search_engines: None,
        groups: Vec::new(),
        resources: Vec::new(),
        notes: Vec::new(),
    };
    for part in parts {
        let (group, name) = match part.split_once(" / ") {
            Some((group, name)) => (Some(group.to_string()), name.to_string()),
            None => (None, (*part).to_string()),
        };
        snapshot.monitors.push(ImportedMonitor {
            source_id: name.clone(),
            name: name.clone(),
            source_type: "component".to_string(),
            monitor_type: Some("Manual".to_string()),
            ..ImportedMonitor::default()
        });
        if let Some(group) = &group {
            if !page.groups.iter().any(|known| &known.key == group) {
                page.groups.push(ImportedStatusPageGroup {
                    key: group.clone(),
                    name: group.clone(),
                    description: None,
                });
            }
        }
        page.resources.push(ImportedStatusPageResource {
            key: name.clone(),
            monitor_source_id: name.clone(),
            group_key: group,
            display_name: name,
            display_description: None,
            show_uptime_percent: true,
            show_status_history_chart: true,
        });
    }
    snapshot.status_pages = vec![page];
    snapshot
}

/// Somebody who gets updates of the page about `parts`, or about all of it.
fn follower(name: &str, parts: &[&str]) -> ImportedStatusPageSubscriber {
    ImportedStatusPageSubscriber {
        source_id: name.to_string(),
        email: format!("{name}@example.com"),
        status_page_source_id: "acme".to_string(),
        resource_keys: strings(parts),
        skip_reason: None,
        notes: Vec::new(),
    }
}

fn planned<'p>(
    plan: &'p ToolImportPlan,
    kind: Kind,
    source_id: &str,
) -> Result<&'p ToolImportPlanItem, String> {
    let wanted = key(kind, source_id);
    (plan.items.iter())
        .find(|item| item.key == wanted)
        .ok_or(format!("the preview has no {wanted}"))
}

/// The parts that a preview or a report names as put on the page.
fn put_on_page(notes: &[ToolImportNote]) -> Vec<String> {
    (notes.iter())
        .filter(|note| note.code == NoteCode::StatusPagePartAdded)
        .filter_map(|note| note.values.as_ref()?.get("name"))
        .filter_map(|name| Some(name.as_str()?.to_string()))
        .collect()
}

/// Ticks `keys` and nothing else.
async fn import_only(
    w: &ImportWorld,
    snapshot: &ToolImportSnapshot,
    keys: &[String],
) -> TestResult<ToolImportReport> {
    let (run_id, _) = w.read(snapshot).await?;
    w.start(&run_id, keys).await?;
    w.work(&run_id).await
}

#[tokio::test]
async fn who_comes_over_after_the_page_follows_the_parts_they_chose() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    w.can_have_monitors().await?;
    let mut snapshot = acme(&["Web / Website", "Web / Shop", "Data / Database", "Docs"]);
    w.import(&snapshot).await?;
    assert_eq!(
        read(&w.pool, PARTS).await?,
        ["Web / Website", "Web / Shop", "Data / Database", "Docs"]
    );
    // Somebody takes the shop off the page.
    sqlx::query(r#"DELETE FROM "StatusPageResource" WHERE "displayName" = 'Shop'"#)
        .execute(&w.pool)
        .await?;

    snapshot.status_page_subscribers = vec![
        follower("ann", &["Website", "Database"]),
        follower("bob", &[]),
        follower("cat", &["Shop", "Docs"]),
    ];
    let (_, plan) = w.read(&snapshot).await?;
    let follows_all = |name: &str| -> Result<bool, String> {
        let item = planned(&plan, Kind::StatusPageSubscriber, name)?;
        Ok(has_note_code(
            &item.notes,
            NoteCode::SubscriberFollowsWholePage,
        ))
    };
    assert!(!follows_all("ann")?);
    assert!(!follows_all("bob")?);
    assert!(follows_all("cat")?, "the preview says it beforehand");
    let page = planned(&plan, Kind::StatusPage, "acme")?;
    assert_eq!(page.action, ToolImportAction::AlreadyImported);

    let keys = ["ann", "bob", "cat"].map(|name| key(Kind::StatusPageSubscriber, name));
    let report = import_only(&w, &snapshot, &keys).await?;
    assert_eq!(
        read(&w.pool, FOLLOWERS).await?,
        [
            "ann@example.com: Database, Website",
            "bob@example.com: the page",
            "cat@example.com: the page",
        ]
    );
    let ann = reported_item(&report, Kind::StatusPageSubscriber, "ann")?;
    assert!(ann.notes.is_empty());
    let cat = reported_item(&report, Kind::StatusPageSubscriber, "cat")?;
    assert_eq!(cat.notes.len(), 1);
    Ok(())
}

#[tokio::test]
async fn what_was_added_to_the_page_since_is_put_in_its_place() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    w.can_have_monitors().await?;
    let (_, report) = w
        .import(&acme(&["Web / Website", "Data / Database", "Docs"]))
        .await?;
    let made = reported_item(&report, Kind::StatusPage, "acme")?;
    assert_eq!(made.outcome, ToolImportOutcome::Created);
    // Somebody gives a group another name.
    sqlx::query(r#"UPDATE "StatusPageGroup" SET "name" = 'Sites' WHERE "name" = 'Web'"#)
        .execute(&w.pool)
        .await?;

    let snapshot = acme(&[
        "Web / Website",
        "Web / Shop",
        "Data / Database",
        "Mobile / App",
        "Docs",
    ]);
    let (plan, report) = w.import(&snapshot).await?;
    let page = planned(&plan, Kind::StatusPage, "acme")?;
    assert_eq!(page.action, ToolImportAction::Create);
    assert_eq!(page.existing_record_id.as_ref(), made.record_ids.first());
    assert_eq!(put_on_page(&page.notes), ["Shop", "App"]);
    let page = reported_item(&report, Kind::StatusPage, "acme")?;
    assert_eq!(page.outcome, ToolImportOutcome::AlreadyImported);
    assert_eq!(page.record_ids, made.record_ids);
    assert_eq!(put_on_page(&page.notes), ["Shop", "App"]);
    assert_eq!(
        read(&w.pool, PARTS).await?,
        [
            "Sites / Website",
            "Sites / Shop",
            "Data / Database",
            "Mobile / App",
            "Docs",
        ]
    );
    assert_eq!(w.offered_items(&snapshot).await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn what_came_over_without_the_page_is_put_on_it_once() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    w.can_have_monitors().await?;
    w.import(&acme(&["Website", "Docs"])).await?;
    let snapshot = acme(&["Website", "Shop", "Docs"]);
    import_only(&w, &snapshot, &[key(Kind::Monitor, "Shop")]).await?;
    assert_eq!(read(&w.pool, PARTS).await?, ["Website", "Docs"]);

    // The first try fails, and it is offered again.
    w.refuse("StatusPageResource", "TRUE").await?;
    for is_refused in [true, false] {
        if !is_refused {
            w.refuse_nothing().await?;
        }
        assert_eq!(w.offered_items(&snapshot).await?, ["StatusPage:acme"]);
        let (_, report) = w.import(&snapshot).await?;
        let page = reported_item(&report, Kind::StatusPage, "acme")?;
        assert_eq!(
            has_note_code(&page.notes, NoteCode::PartNotAdded),
            is_refused
        );
        assert_eq!(put_on_page(&page.notes).is_empty(), is_refused);
    }
    assert_eq!(read(&w.pool, PARTS).await?, ["Website", "Shop", "Docs"]);

    // Whoever takes it off again is not asked once more.
    sqlx::query(r#"DELETE FROM "StatusPageResource" WHERE "displayName" = 'Shop'"#)
        .execute(&w.pool)
        .await?;
    assert_eq!(w.offered_items(&snapshot).await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_page_that_lacks_a_refused_part_is_finished_by_the_next_import() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    w.can_have_monitors().await?;
    let snapshot = acme(&["Web / Website", "Web / Shop", "Docs"]);
    w.refuse("StatusPageResource", r#"NEW."displayName" = 'Shop'"#)
        .await?;
    let (_, report) = w.import(&snapshot).await?;
    let page = reported_item(&report, Kind::StatusPage, "acme")?;
    assert!(has_note_code(&page.notes, NoteCode::PartNotAdded));
    assert_eq!(read(&w.pool, PARTS).await?, ["Web / Website", "Docs"]);

    w.refuse_nothing().await?;
    let (plan, _) = w.import(&snapshot).await?;
    let page = planned(&plan, Kind::StatusPage, "acme")?;
    assert!(has_note_code(&page.notes, NoteCode::UnfinishedIsCompleted));
    assert_eq!(
        read(&w.pool, PARTS).await?,
        ["Web / Website", "Web / Shop", "Docs"]
    );
    assert_eq!(w.offered_items(&snapshot).await?, Vec::<String>::new());
    Ok(())
}

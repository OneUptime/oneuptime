//! Moving over from Atlassian Statuspage (#14473): a recorded organization -
//! one page, with two component groups, components in each state, and
//! subscribers by email and by other means - is answered by a local server
//! standing in for Statuspage's REST API v1. The real adapter reads it (the
//! run flow, on a worker), the preview says what each thing becomes and what
//! stays in Statuspage, and the import, with the person's word on
//! subscribers, makes it in a fresh database as the project's owner, who
//! already set up a manual monitor for the database by hand.
//!
//! The test checks the effect: the manual monitors the components become,
//! the status page with its groups and the parts it shows - each pointing at
//! the monitor made for its component, or the one the project had - the
//! email subscribers, confirmed, sent nothing, following the parts they
//! chose, what the run said of each item, and that a second read offers
//! nothing twice.

use super::*;

/// Statuspage's API.
const HOST: &str = "api.statuspage.io";

/// The key, as Statuspage is sent it.
const AUTHORIZATION: &str = "OAuth sp-key";

/// The page's item in the preview.
const PAGE_KEY: &str = "StatusPage:pg1acme";

/// The monitors the import makes of the page's components, in the page's order.
const MADE: [(&str, &str); 3] = [
    ("Monitor:cmp3email", "Email delivery"),
    ("Monitor:cmp1webapp", "Web app"),
    ("Monitor:cmp2api", "API"),
];

/// The page's last component, which the project has a manual monitor for.
const DATABASE_KEY: &str = "Monitor:cmp4database";

/// Who follows the page by email and confirmed, as the preview names them.
const SUBSCRIBERS: [(&str, &str); 3] = [
    ("StatusPageSubscriber:sub1", "ann@example.com"),
    ("StatusPageSubscriber:sub2", "bob@example.com"),
    ("StatusPageSubscriber:sub3", "carol@example.com"),
];

/// The parts of the page each of them follows; none: all of it.
const FOLLOWS: [(&str, &[&str]); 3] = [
    ("ann@example.com", &[]),
    ("bob@example.com", &["Web app"]),
    ("carol@example.com", &["API", "Database"]),
];

/// The page, as `GET /v1/pages` lists it.
fn acme() -> Value {
    json!({
        "id": "pg1acme",
        "name": "Acme",
        "headline": "Acme systems",
        "page_description": "Live status of Acme",
        "subdomain": "acme",
        "domain": "status.acme.com",
        "url": "https://www.acme.example",
        "time_zone": "Etc/UTC",
        "viewers_must_be_team_members": false,
        "ip_restrictions": null,
        "allow_page_subscribers": true,
        "allow_incident_subscribers": true,
        "allow_email_subscribers": true,
        "allow_sms_subscribers": true,
        "allow_webhook_subscribers": true,
        "hidden_from_search": true,
        "favicon_logo": { "url": "https://cdn.acme.example/favicon.png", "size": 1024 },
        "transactional_logo": null,
        "hero_cover": null,
        "created_at": "2024-03-01T09:00:00.000Z",
        "updated_at": "2026-11-30T17:20:00.000Z"
    })
}

/// The page's components, out of the order it shows them in; each group is
/// listed among them too.
fn components() -> Value {
    json!([
        {
            "id": "grp1website", "page_id": "pg1acme", "group": true, "group_id": null,
            "name": "Website", "position": 1, "status": "operational",
            "components": ["cmp1webapp", "cmp2api"]
        },
        {
            "id": "cmp2api", "page_id": "pg1acme", "group": false, "group_id": "grp1website",
            "name": "API", "description": null, "position": 3,
            "status": "degraded_performance", "showcase": false, "only_show_if_degraded": false
        },
        {
            "id": "cmp1webapp", "page_id": "pg1acme", "group": false, "group_id": "grp1website",
            "name": "Web app", "description": "The app", "position": 2,
            "status": "operational", "showcase": true, "only_show_if_degraded": false
        },
        {
            "id": "grp2data", "page_id": "pg1acme", "group": true, "group_id": null,
            "name": "Data", "position": 4, "status": "major_outage",
            "components": ["cmp4database"]
        },
        {
            "id": "cmp4database", "page_id": "pg1acme", "group": false, "group_id": "grp2data",
            "name": "Database", "position": 5, "status": "major_outage", "showcase": true
        },
        {
            "id": "cmp3email", "page_id": "pg1acme", "group": false, "group_id": null,
            "name": "Email delivery", "position": 0, "status": "operational", "showcase": true
        }
    ])
}

/// The page's component groups, out of order.
fn component_groups() -> Value {
    json!([
        {
            "id": "grp2data", "page_id": "pg1acme", "name": "Data", "description": null,
            "position": 4, "components": ["cmp4database"]
        },
        {
            "id": "grp1website", "page_id": "pg1acme", "name": "Website",
            "description": "Public website", "position": 1,
            "components": ["cmp1webapp", "cmp2api"]
        }
    ])
}

/// Who follows the page, and how, with the state Statuspage keeps each in.
fn subscribers() -> Vec<(&'static str, Value)> {
    vec![
        (
            "active",
            json!({ "id": "sub1", "mode": "email", "email": "Ann@Example.com", "components": [] }),
        ),
        (
            "active",
            json!({ "id": "sub2", "mode": "email", "email": "bob@example.com", "components": ["cmp1webapp"] }),
        ),
        // A component written as an object is read by its id.
        (
            "active",
            json!({
                "id": "sub3", "mode": "email", "email": "carol@example.com",
                "components": [{ "id": "cmp2api" }, "cmp4database"]
            }),
        ),
        // Not an address: the read leaves it out.
        (
            "active",
            json!({ "id": "sub4", "mode": "email", "email": "dan at example.com", "components": [] }),
        ),
        // Never confirmed their address: not asked for.
        (
            "unconfirmed",
            json!({ "id": "sub5", "mode": "email", "email": "eve@example.com", "components": [] }),
        ),
        // By text message, by webhook (whose failures go to an address) and
        // in Slack: counted and named, not moved.
        (
            "active",
            json!({ "id": "sub6", "mode": "sms", "phone_number": "5555550100", "phone_country": "US", "components": [] }),
        ),
        (
            "active",
            json!({ "id": "sub7", "mode": "sms", "phone_number": "5555550101", "phone_country": "US", "components": [] }),
        ),
        (
            "active",
            json!({
                "id": "sub8", "mode": "webhook", "endpoint": "https://hooks.acme.example/statuspage",
                "email": "ops@example.com", "components": []
            }),
        ),
        (
            "active",
            json!({ "id": "sub9", "mode": "slack", "workspace_name": "Acme", "components": [] }),
        ),
    ]
}

/// Statuspage's REST API v1, as the organization answers it.
fn statuspage(path: &str, query: &HashMap<String, String>) -> Answer {
    match path {
        "/v1/pages" => (200, Value::Array(vec![acme()])),
        "/v1/pages/pg1acme/components" => (200, components()),
        "/v1/pages/pg1acme/component-groups" => (200, component_groups()),
        "/v1/pages/pg1acme/subscribers" => {
            // Statuspage answers with who is asked for: of one kind, in one state.
            let kind = query.get("type").map(String::as_str);
            let state = query.get("state").map_or("active", String::as_str);
            let asked: Vec<Value> = subscribers()
                .into_iter()
                .filter(|(subscribed, subscriber)| {
                    (state == "all" || *subscribed == state)
                        && kind.is_none_or(|kind| subscriber["mode"] == kind)
                })
                .map(|(_, subscriber)| subscriber)
                .collect();
            (200, Value::Array(asked))
        }
        "/v1/pages/pg1acme/subscribers/count" => (
            200,
            json!({ "email": 4, "sms": 2, "webhook": 1, "slack": 1, "teams": 0, "integration_partner": 0 }),
        ),
        _ => (404, json!({ "error": "Not found" })),
    }
}

fn read_body() -> Value {
    json!({ "source": "AtlassianStatuspage", "apiKey": "sp-key" })
}

#[tokio::test]
async fn a_statuspage_page_is_read_and_imported_with_its_groups_parts_and_email_subscribers(
) -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    // The project's owner already tracks the database by hand.
    let operational: String = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "MonitorStatus"
            WHERE "projectId" = $1::uuid AND "isOperationalState" = true AND "deletedAt" IS NULL
            ORDER BY "priority" ASC NULLS LAST, "_id" ASC LIMIT 1"#,
    )
    .bind(&project.project_id)
    .fetch_one(&project.pool)
    .await?;
    let database = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
                                  "monitorType", "currentMonitorStatusId")
           VALUES ($1, now(), now(), 1, $2::uuid, 'Database', $3, 'Manual', $4::uuid)"#,
    )
    .bind(database)
    .bind(&project.project_id)
    .bind(format!("database-{}", database.simple()))
    .bind(&operational)
    .execute(&project.pool)
    .await?;
    let database = database.to_string();

    let (transport, seen) = serve(HOST, AUTHORIZATION, statuspage).await?;
    let (run_id, preview) = project.read(transport, read_body()).await?;

    // Asked as Node asks: each list from its first page - the whole of it,
    // short of a hundred - and only those who follow by email and confirmed.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    assert_eq!(
        requests,
        [
            "/v1/pages",
            "/v1/pages/pg1acme/components?per_page=100",
            "/v1/pages/pg1acme/component-groups?per_page=100",
            "/v1/pages/pg1acme/subscribers?type=email&state=active&limit=100",
            "/v1/pages/pg1acme/subscribers/count",
        ]
    );

    // ---- The preview: what is made, what is not, and why.

    // One page: the account is named after it.
    assert_eq!(preview["run"]["accountName"], "Acme");
    let plan = &preview["plan"];
    assert_eq!(
        plan["notes"],
        json!([]),
        "nothing said of the read as a whole"
    );
    let items = &plan["items"];
    let keys: Vec<&str> = items
        .as_array()
        .ok_or("the plan's items")?
        .iter()
        .filter_map(|planned| planned["key"].as_str())
        .collect();
    let monitor_keys: Vec<&str> = MADE
        .iter()
        .map(|(key, _)| *key)
        .chain([DATABASE_KEY])
        .collect();
    // Each component a manual monitor - the groups listed among them are the
    // page's groups - then the page, then who follows it by email: not the
    // address that is not one, nor whoever never confirmed, nor those who
    // follow by text message, webhook or Slack.
    let expected: Vec<&str> = monitor_keys
        .iter()
        .copied()
        .chain([PAGE_KEY])
        .chain(SUBSCRIBERS.iter().map(|(key, _)| *key))
        .collect();
    assert_eq!(keys, expected);
    for (key, name) in MADE {
        let monitor = item(items, key)?;
        assert_eq!(monitor["name"], name, "{key}");
        assert_eq!(monitor["action"], "Create", "{key}");
        assert_eq!(monitor["isSelectedByDefault"], true, "{key}");
        assert_eq!(monitor["summary"]["monitorType"], "Manual", "{key}");
    }
    // The project has a manual monitor of that name already: the component
    // is that monitor, and no second one is made.
    let matched = item(items, DATABASE_KEY)?;
    assert_eq!(matched["name"], "Database");
    assert_eq!(matched["action"], "Match");
    assert_eq!(
        matched["reason"],
        json!({ "code": "MonitorAlreadyChecked", "values": { "name": "Database" } })
    );
    assert_eq!(matched["existingRecordId"], json!(database));
    assert_eq!(matched["isSelectable"], false);
    // A component's status today is not copied: its monitor starts operational.
    for key in ["Monitor:cmp2api", DATABASE_KEY] {
        assert_eq!(
            item(items, key)?["notes"],
            json!([{ "code": "MonitorStatusNotCopied" }]),
            "{key}"
        );
    }
    for key in ["Monitor:cmp3email", "Monitor:cmp1webapp"] {
        assert_eq!(item(items, key)?["notes"], json!([]), "{key}");
    }
    let page = item(items, PAGE_KEY)?;
    assert_eq!(page["name"], "Acme");
    assert_eq!(page["action"], "Create");
    assert_eq!(page["isSelectedByDefault"], true);
    assert_eq!(page["summary"]["resourceCount"], 4);
    assert_eq!(page["summary"]["groupCount"], 2);
    // It shows the monitors its components are.
    assert_eq!(page["references"], json!(monitor_keys));
    // What stays in Statuspage is said: the page's own domain, its logo, and
    // the four who follow it by text message, webhook or Slack.
    assert_eq!(
        page["notes"],
        json!([
            { "code": "StatusPageCustomDomain", "values": { "domain": "status.acme.com" } },
            { "code": "StatusPageBrandingLeftOut" },
            { "code": "SubscribersLeftOut", "values": { "count": 4 } }
        ])
    );
    for (key, email) in SUBSCRIBERS {
        let subscriber = item(items, key)?;
        assert_eq!(subscriber["name"], email, "{key}");
        assert_eq!(subscriber["action"], "Create", "{key}");
        // Offered, not ticked: they come over only with the person's word.
        assert_eq!(subscriber["isSelectable"], true, "{key}");
        assert_eq!(subscriber["isSelectedByDefault"], false, "{key}");
        assert_eq!(subscriber["summary"]["statusPageName"], "Acme", "{key}");
        assert_eq!(subscriber["references"], json!([PAGE_KEY]), "{key}");
    }

    // ---- The import of all it offers, with the person's word on subscribers.

    let ticked: Vec<&str> = expected
        .iter()
        .copied()
        .filter(|key| *key != DATABASE_KEY)
        .collect();
    let refused = runs::start_import(
        &project.pool,
        &project.project_id,
        &project.owner_id,
        &run_id,
        &json!({ "selectedKeys": ticked }),
        Utc::now(),
    )
    .await
    .err()
    .ok_or("subscribers without consent are refused")?;
    assert_eq!(
        refused.to_string(),
        "Confirm that you may move the subscribers you ticked, or untick them."
    );
    let report = project.import_keys(&run_id, &ticked, true).await?;
    for key in &ticked {
        assert_eq!(outcome_of(&report, key)?, "Created", "{key}: {report}");
    }
    let reported = &report["items"];
    let matched = item(reported, DATABASE_KEY)?;
    assert_eq!(matched["outcome"], "Matched");
    assert_eq!(matched["recordIds"], json!([database]));
    assert_eq!(matched["reason"]["code"], "MonitorAlreadyChecked");
    assert_eq!(
        item(reported, "Monitor:cmp2api")?["notes"],
        json!([{ "code": "MonitorStatusNotCopied" }])
    );
    // Every part came over, in its group: nothing more is said of the page
    // than the preview said.
    assert_eq!(item(reported, PAGE_KEY)?["notes"], page["notes"]);
    // Each follows the parts they chose: nothing to say.
    for (key, _) in SUBSCRIBERS {
        assert_eq!(item(reported, key)?["notes"], json!([]), "{key}");
    }
    assert_eq!(
        project.plan(&run_id).await?["run"]["counts"],
        json!({
            "Created": 7, "Invited": 0, "Matched": 1,
            "AlreadyImported": 0, "Skipped": 0, "Failed": 0
        })
    );

    // ---- The monitors: manual, as the components were.

    let mut monitor_ids: HashMap<&str, Value> = HashMap::new();
    for (key, name) in MADE {
        let monitor = project.row("Monitor", "name", name).await?;
        // No step for a probe and no interval: a person sets its status, as in
        // Statuspage.
        assert_eq!(monitor["monitorType"], "Manual", "{name}");
        assert_eq!(monitor["monitorSteps"], Value::Null, "{name}");
        assert_eq!(monitor["monitoringInterval"], Value::Null, "{name}");
        // Whatever its status in Statuspage today, it starts operational.
        assert_eq!(
            monitor["currentMonitorStatusId"],
            json!(operational),
            "{name}"
        );
        assert_eq!(monitor["disableActiveMonitoring"], false, "{name}");
        // One import, one report: no "created" message for each monitor.
        assert_eq!(monitor["isOwnerNotifiedOfResourceCreation"], true, "{name}");
        monitor_ids.insert(key, monitor["_id"].clone());
    }
    assert_eq!(
        project.row("Monitor", "name", "Web app").await?["description"],
        "The app"
    );
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "Monitor" WHERE "projectId" = $1::uuid AND "name" = 'Database' AND "deletedAt" IS NULL"#,
                &[project.project_id.as_str()],
            )
            .await?,
        1,
        "the database's monitor is the one the project had"
    );
    monitor_ids.insert(DATABASE_KEY, json!(database));

    // ---- The page, its groups and the parts it shows.

    let page_row = project.row("StatusPage", "name", "Acme").await?;
    let page_id = page_row["_id"].as_str().ok_or("the page's id")?.to_string();
    assert_eq!(page_row["pageTitle"], "Acme");
    assert_eq!(page_row["pageDescription"], "Live status of Acme");
    assert_eq!(page_row["isPublicStatusPage"], true);
    assert_eq!(page_row["enableEmailSubscribers"], true);
    // Bob and Carol chose what they follow: the page lets its visitors choose.
    assert_eq!(page_row["allowSubscribersToChooseResources"], true);
    // Kept from search engines in Statuspage, and so in OneUptime.
    assert_eq!(page_row["enableSearchEngineIndexing"], false);
    assert_eq!(page_row["isOwnerNotifiedOfResourceCreation"], true);
    let groups = project
        .rows_of("StatusPageGroup", "statusPageId", &page_id)
        .await?;
    assert_eq!(groups.len(), 2, "{groups:?}");
    // In the page's order.
    assert_eq!(groups[0]["name"], "Website");
    assert_eq!(groups[0]["description"], "Public website");
    assert_eq!(groups[0]["order"], 1);
    assert_eq!(groups[1]["name"], "Data");
    assert_eq!(groups[1]["description"], Value::Null);
    assert_eq!(groups[1]["order"], 2);
    let resources = project
        .rows_of("StatusPageResource", "statusPageId", &page_id)
        .await?;
    assert_eq!(resources.len(), 4, "{resources:?}");
    let website = groups[0]["_id"].clone();
    let data = groups[1]["_id"].clone();
    // In the page's order, each showing its component's monitor, in its
    // group; the part Statuspage does not showcase shows no uptime bars.
    let shown = [
        ("Email delivery", "Monitor:cmp3email", Value::Null, true),
        ("Web app", "Monitor:cmp1webapp", website.clone(), true),
        ("API", "Monitor:cmp2api", website, false),
        ("Database", DATABASE_KEY, data, true),
    ];
    for (index, (resource, (name, monitor, group, showcase))) in
        resources.iter().zip(&shown).enumerate()
    {
        let monitor_id = monitor_ids.get(monitor).ok_or("the part's monitor")?;
        assert_eq!(resource["displayName"], *name);
        assert_eq!(resource["monitorId"], *monitor_id, "{name}");
        assert_eq!(resource["statusPageGroupId"], *group, "{name}");
        assert_eq!(resource["order"], index + 1, "{name}");
        assert_eq!(resource["showCurrentStatus"], true, "{name}");
        assert_eq!(resource["showUptimePercent"], *showcase, "{name}");
        assert_eq!(resource["showStatusHistoryChart"], *showcase, "{name}");
    }
    assert_eq!(resources[0]["displayDescription"], Value::Null);
    assert_eq!(resources[1]["displayDescription"], "The app");

    // ---- The subscribers: confirmed, sent nothing, following what they chose.

    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "StatusPageSubscriber" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
                &[project.project_id.as_str()],
            )
            .await?,
        3,
        "only those who follow by email and confirmed come over"
    );
    let resource_ids: HashMap<&str, &str> = resources
        .iter()
        .filter_map(|resource| Some((resource["displayName"].as_str()?, resource["_id"].as_str()?)))
        .collect();
    for (email, parts) in FOLLOWS {
        let subscriber = project
            .row("StatusPageSubscriber", "subscriberEmail", email)
            .await?;
        assert_eq!(subscriber["statusPageId"], json!(page_id), "{email}");
        assert_eq!(subscriber["isSubscriptionConfirmed"], true, "{email}");
        assert_eq!(subscriber["sendYouHaveSubscribedMessage"], false, "{email}");
        assert_eq!(subscriber["isSubscribedToAllEventTypes"], true, "{email}");
        assert_eq!(
            subscriber["isSubscribedToAllResources"],
            parts.is_empty(),
            "{email}"
        );
        let mut followed: Vec<String> = sqlx::query_scalar(
            r#"SELECT "statusPageResourceId"::text FROM "StatusPageSubscriberStatusPageResource"
                WHERE "statusPageSubscriberId" = $1::uuid"#,
        )
        .bind(subscriber["_id"].as_str().ok_or("the subscriber's id")?)
        .fetch_all(&project.pool)
        .await?;
        followed.sort();
        let mut chosen: Vec<String> = parts
            .iter()
            .filter_map(|part| resource_ids.get(part).map(|id| (*id).to_string()))
            .collect();
        chosen.sort();
        assert_eq!(chosen.len(), parts.len(), "{email}");
        assert_eq!(followed, chosen, "{email}");
    }

    // Each record made is remembered, whole, against this run.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#,
                &[&run_id],
            )
            .await?,
        7
    );

    // ---- Read again: nothing is offered twice.

    // What came over is there already; and the subscribers brought over are
    // read past (Node's `importedSubscriberIds`), so a page with more of them
    // than one read collects comes over one import after another.
    let (transport, _) = serve(HOST, AUTHORIZATION, statuspage).await?;
    let (_, again) = project.read(transport, read_body()).await?;
    let again_items = &again["plan"]["items"];
    for key in MADE.iter().map(|(key, _)| *key).chain([PAGE_KEY]) {
        assert_eq!(
            item(again_items, key)?["action"],
            "AlreadyImported",
            "{key}"
        );
    }
    assert_eq!(item(again_items, DATABASE_KEY)?["action"], "Match");
    for (key, _) in SUBSCRIBERS {
        assert!(
            item(again_items, key).is_err(),
            "{key} came over before: it is read past, not offered again"
        );
    }
    Ok(())
}

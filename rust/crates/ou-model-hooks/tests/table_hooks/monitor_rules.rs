//! The rules that fill a status page with monitors and monitor groups, and an SLO with
//! monitors: what they match goes on and comes off with every change of the rule, the record or
//! its labels, and what a person added stays.

use crate::support::{bad_data, refusal, Api, TestResult};
use http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

/// A project with a status page, two labels, and the status a new monitor starts in.
struct Site {
    api: Api,
    page: Uuid,
    production: Uuid,
    staging: Uuid,
}

impl Site {
    async fn start() -> TestResult<Option<Self>> {
        let Some(api) = Api::start().await? else {
            return Ok(None);
        };
        let status = json!({
            "name": "Operational", "slug": "operational", "color": "#22c55e", "priority": 1,
            "isOperationalState": true,
        });
        api.written("MonitorStatus", status).await?;
        let page = api
            .written("StatusPage", json!({ "name": "Acme", "slug": "acme" }))
            .await?;
        let label = |name: &'static str| {
            api.written(
                "Label",
                json!({ "name": name, "slug": name.to_lowercase(), "color": "#3b82f6" }),
            )
        };
        let (production, staging) = (label("Production").await?, label("Staging").await?);
        Ok(Some(Self {
            page,
            production,
            staging,
            api,
        }))
    }

    /// A monitor added as a person adds one.
    async fn monitor(&self, name: &str, labels: &[Uuid]) -> TestResult<Uuid> {
        let data = json!({ "name": name, "monitorType": "Manual", "labels": ids(labels) });
        self.api.added("monitor", data).await
    }

    /// What the page shows, by name: whether a rule put it there, and the group it is in.
    async fn shown(&self) -> TestResult<Vec<(String, bool, Option<Uuid>)>> {
        let mut shown: Vec<(String, bool, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "displayName",
                      COALESCE("statusPageMonitorRuleId", "statusPageMonitorGroupRuleId") IS NOT NULL,
                      "statusPageGroupId"
               FROM "StatusPageResource" WHERE "statusPageId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.page)
        .fetch_all(&self.api.pool)
        .await?;
        shown.sort();
        Ok(shown)
    }

    /// The names of what the page shows by its rules.
    async fn by_rule(&self) -> TestResult<Vec<String>> {
        let shown = self.shown().await?;
        let by_rule = shown.into_iter().filter(|(_, by_rule, _)| *by_rule);
        Ok(by_rule.map(|(name, ..)| name).collect())
    }

    async fn edited(&self, path: &str, id: Uuid, data: Value) -> TestResult {
        let answer = self.api.edit(path, id, data).await?;
        assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
        Ok(())
    }

    async fn deleted(&self, path: &str, id: Uuid) -> TestResult {
        let answer = self.api.remove(path, id).await?;
        assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
        Ok(())
    }
}

fn ids(records: &[Uuid]) -> Value {
    records.iter().map(|id| json!({ "_id": id })).collect()
}

const PAGE_RULE: &str = "status-page-monitor-rule";

#[tokio::test]
async fn a_status_page_shows_the_monitors_its_rules_match() -> TestResult {
    let site = ou_testkit::or_skip!(Site::start().await?);
    let (api, production) = (&site.api, site.production);
    let checkout = site.monitor("api-checkout", &[production]).await?;
    let shop = site.monitor("web-shop", &[]).await?;
    let by_hand = json!({
        "statusPageId": site.page, "monitorId": shop, "displayName": "Shop, by hand",
    });
    api.added("status-page-resource", by_hand).await?;

    // A rule that asks nothing, or what can never match, is refused.
    let rule = |more: Value| {
        let mut data =
            json!({ "name": "Production", "statusPageId": site.page, "isEnabled": true });
        if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) {
            data.extend(more.clone());
        }
        data
    };
    let nothing = "A status page monitor rule needs at least one match criterion: monitor labels, a monitor name pattern, or a monitor description pattern. Use .* as the name pattern to match every monitor.";
    let answer = api.add(PAGE_RULE, rule(json!({}))).await?;
    assert_eq!(refusal(&answer), bad_data(nothing), "{answer:?}");
    let answer = api
        .add(PAGE_RULE, rule(json!({ "monitorNamePattern": "api-(01" })))
        .await?;
    assert_eq!(answer.0, StatusCode::BAD_REQUEST, "{answer:?}");

    // What matches already goes on at once, and what a person added stays theirs.
    let by_label = api
        .added(
            PAGE_RULE,
            rule(json!({ "monitorLabels": ids(&[production]) })),
        )
        .await?;
    assert_eq!(site.by_rule().await?, ["api-checkout"]);
    site.edited("monitor", shop, json!({ "labels": ids(&[production]) }))
        .await?;
    assert_eq!(
        site.shown().await?,
        [
            ("Shop, by hand".to_string(), false, None),
            ("api-checkout".to_string(), true, None),
        ]
    );
    // So does a monitor made later. One renamed keeps the name the page shows.
    let orders = site.monitor("api-orders", &[production]).await?;
    site.edited("monitor", checkout, json!({ "name": "checkout" }))
        .await?;
    assert_eq!(site.by_rule().await?, ["api-checkout", "api-orders"]);

    // The rule's group and options are its resources'.
    let group = api
        .added(
            "status-page-group",
            json!({ "name": "Core", "statusPageId": site.page }),
        )
        .await?;
    site.edited(
        PAGE_RULE,
        by_label,
        json!({ "statusPageGroupId": group, "showUptimePercent": false }),
    )
    .await?;
    let hidden: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageResource"
           WHERE "statusPageGroupId" = $1 AND NOT "showUptimePercent" AND "deletedAt" IS NULL"#,
    )
    .bind(group)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(hidden, 2);

    // A second rule shows nothing twice, and takes over what the first lets go.
    let by_name = api
        .added(PAGE_RULE, rule(json!({ "monitorNamePattern": "api-*" })))
        .await?;
    assert_eq!(site.shown().await?.len(), 3);
    site.edited("monitor", orders, json!({ "labels": [] }))
        .await?;
    let owner: Uuid = sqlx::query_scalar(
        r#"SELECT "statusPageMonitorRuleId" FROM "StatusPageResource"
           WHERE "monitorId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(orders)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(owner, by_name);

    // An edit may not empty a rule out.
    let answer = api
        .edit(PAGE_RULE, by_label, json!({ "monitorLabels": [] }))
        .await?;
    assert_eq!(refusal(&answer), bad_data(nothing), "{answer:?}");

    // A rule switched off, or deleted, takes off what it put on, and no more.
    site.edited(PAGE_RULE, by_name, json!({ "isEnabled": false }))
        .await?;
    assert_eq!(site.by_rule().await?, ["api-checkout"]);
    site.edited(PAGE_RULE, by_name, json!({ "isEnabled": true }))
        .await?;
    site.edited("monitor", checkout, json!({ "name": "api-checkout" }))
        .await?;
    site.deleted(PAGE_RULE, by_label).await?;
    // The first rule's monitor is the second's now.
    assert_eq!(site.by_rule().await?, ["api-checkout", "api-orders"]);
    site.deleted(PAGE_RULE, by_name).await?;
    assert_eq!(
        site.shown().await?,
        [("Shop, by hand".to_string(), false, None)]
    );
    Ok(())
}

/// A rule's conditions are read as its columns are, and a label's delete takes off what only it
/// had matched.
#[tokio::test]
async fn a_status_page_shows_the_monitor_groups_its_rules_match() -> TestResult {
    let site = ou_testkit::or_skip!(Site::start().await?);
    let api = &site.api;
    let path = "status-page-monitor-group-rule";
    let labelled = |labels: &[Uuid]| {
        json!([{
            "field": "monitorGroupLabels",
            "operator": "HasAnyOf",
            "value": labels,
        }])
    };
    let rule = |filters: Value| {
        json!({
            "name": "Groups",
            "statusPageId": site.page,
            "isEnabled": true,
            "criteria": { "schemaVersion": 1, "filterCondition": "All", "filters": filters },
        })
    };
    let answer = api.add(path, rule(json!([]))).await?;
    assert_eq!(
        refusal(&answer),
        bad_data("A status page monitor group rule needs at least one match condition."),
        "{answer:?}"
    );
    api.added(path, rule(labelled(&[site.staging, site.production])))
        .await?;
    let group = |name: &str, labels: &[Uuid]| {
        let data = json!({ "name": name, "labels": ids(labels) });
        async move { api.added("monitor-group", data).await }
    };
    let payments = group("Payments", &[site.production]).await?;
    group("Sandbox", &[site.staging]).await?;
    group("Other", &[]).await?;
    assert_eq!(site.by_rule().await?, ["Payments", "Sandbox"]);
    site.edited("monitor-group", payments, json!({ "labels": [] }))
        .await?;
    assert_eq!(site.by_rule().await?, ["Sandbox"]);
    site.deleted("label", site.staging).await?;
    assert!(site.by_rule().await?.is_empty());
    Ok(())
}

/// An SLO of the project, as a person adds one.
async fn slo(site: &Site, more: Value) -> TestResult<Uuid> {
    let mut data = json!({ "name": "Checkout", "targetPercentage": 99.9 });
    if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) {
        data.extend(more.clone());
    }
    site.api.added(SLO, data).await
}

/// The names of the SLO's monitors, and which of them its rules attached.
async fn measured(site: &Site, slo: Uuid) -> TestResult<Vec<(String, bool)>> {
    Ok(sqlx::query_as(
        r#"SELECT m."name", EXISTS (
                      SELECT 1 FROM "ServiceLevelObjectiveAutoAddedMonitor" a
                      WHERE a."serviceLevelObjectiveId" = s."serviceLevelObjectiveId"
                        AND a."monitorId" = s."monitorId")
           FROM "ServiceLevelObjectiveMonitor" s JOIN "Monitor" m ON m."_id" = s."monitorId"
           WHERE s."serviceLevelObjectiveId" = $1 ORDER BY 1"#,
    )
    .bind(slo)
    .fetch_all(&site.api.pool)
    .await?)
}

/// What the SLO's feed says of its monitor rules, oldest first: the event, and its words without
/// the links.
async fn feed(site: &Site, slo: Uuid) -> TestResult<Vec<(String, String)>> {
    let said: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "serviceLevelObjectiveFeedEventType", "feedInfoInMarkdown"
           FROM "ServiceLevelObjectiveFeed"
           WHERE "serviceLevelObjectiveId" = $1
             AND "serviceLevelObjectiveFeedEventType" LIKE 'Monitor%' ORDER BY "createdAt", "_id""#,
    )
    .bind(slo)
    .fetch_all(&site.api.pool)
    .await?;
    let page = format!(
        "(http://localhost/dashboard/{}/slos/{slo})",
        site.api.project
    );
    Ok(said
        .into_iter()
        .map(|(event, words)| (event, words.replace(&page, "")))
        .collect())
}

const SLO: &str = "service-level-objective";
const SLO_RULE: &str = "service-level-objective-monitor-rule";

#[tokio::test]
async fn an_slo_measures_the_monitors_its_rules_match() -> TestResult {
    let site = ou_testkit::or_skip!(Site::start().await?);
    let (api, production) = (&site.api, site.production);
    site.monitor("api-checkout", &[production]).await?;
    let shop = site.monitor("web-shop", &[]).await?;
    let slo = slo(&site, json!({ "monitors": ids(&[shop]) })).await?;
    let rule = |more: Value| {
        let mut data = json!({
            "name": "Production", "serviceLevelObjectiveId": slo, "isEnabled": true,
        });
        if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) {
            data.extend(more.clone());
        }
        data
    };
    for (data, refused) in [
        (
            json!({}),
            "An SLO monitor rule needs at least one match criterion: monitor labels, a monitor type, a monitor name pattern, or a monitor description pattern. Use .* as the name pattern to match every monitor in the project.",
        ),
        (
            json!({ "monitorType": "Fax" }),
            "Monitor type criteria require a valid monitor type.",
        ),
    ] {
        let answer = api.add(SLO_RULE, rule(data)).await?;
        assert_eq!(refusal(&answer), bad_data(refused), "{answer:?}");
    }

    let by_label = api
        .added(
            SLO_RULE,
            rule(json!({ "monitorLabels": ids(&[production]) })),
        )
        .await?;
    let row = |name: &str, by_rule: bool| (name.to_string(), by_rule);
    assert_eq!(
        measured(&site, slo).await?,
        [row("api-checkout", true), row("web-shop", false)]
    );
    // A monitor made later is measured too. A person adds none while a rule does, nor takes off
    // one of its, and may take off one a person added.
    let orders = site.monitor("api-orders", &[production]).await?;
    assert_eq!(measured(&site, slo).await?.len(), 3);
    let other = site.monitor("other", &[]).await?;
    let has: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "ServiceLevelObjectiveMonitor" WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo)
    .fetch_all(&api.pool)
    .await?;
    let added: Vec<Uuid> = has.iter().copied().chain([other]).collect();
    let answer = api
        .edit(SLO, slo, json!({ "monitors": ids(&added) }))
        .await?;
    assert_eq!(
        refusal(&answer),
        bad_data("This SLO's monitors are managed by its monitor rules. Disable the rules to add monitors by hand."),
        "{answer:?}"
    );
    let answer = api
        .edit(SLO, slo, json!({ "monitors": ids(&[shop]) }))
        .await?;
    assert_eq!(
        refusal(&answer),
        bad_data("A monitor rule attached this monitor, so removing it by hand would not stick: the rule would attach it again. Change or disable the rule to detach it."),
        "{answer:?}"
    );
    let without_shop: Vec<Uuid> = has.into_iter().filter(|id| *id != shop).collect();
    site.edited(SLO, slo, json!({ "monitors": ids(&without_shop) }))
        .await?;

    // A label taken off the monitor takes it off the SLO; a rule switched off, every one.
    site.edited("monitor", orders, json!({ "labels": [] }))
        .await?;
    assert_eq!(measured(&site, slo).await?, [row("api-checkout", true)]);
    site.edited(SLO_RULE, by_label, json!({ "isEnabled": false }))
        .await?;
    assert_eq!(measured(&site, slo).await?, []);
    site.edited(
        SLO_RULE,
        by_label,
        json!({ "isEnabled": true, "monitorLabels": [], "monitorType": "Manual", "monitorNamePattern": "*o*" }),
    )
    .await?;
    let all = ["api-checkout", "api-orders", "other", "web-shop"];
    assert_eq!(measured(&site, slo).await?, all.map(|name| row(name, true)));
    // The same form saved again changes nothing, and says nothing.
    site.edited(SLO_RULE, by_label, json!({ "monitorNamePattern": "*o*" }))
        .await?;
    site.deleted(SLO_RULE, by_label).await?;
    assert_eq!(measured(&site, slo).await?, []);

    let said = feed(&site, slo).await?;
    let said: Vec<(&str, &str)> = said
        .iter()
        .map(|(event, words)| (event.as_str(), words.as_str()))
        .collect();
    assert_eq!(
        said,
        [
            (
                "MonitorRuleAdded",
                "🧩 Added monitor rule **Production** to [SLO Checkout]. Monitors it matches are attached to this SLO.",
            ),
            (
                "MonitorsAttached",
                "🔗 Monitor rules attached **api-checkout** to [SLO Checkout]. It now counts towards this SLO.",
            ),
            (
                "MonitorsAttached",
                "🔗 Monitor rules attached **api-orders** to [SLO Checkout]. It now counts towards this SLO.",
            ),
            (
                "MonitorsDetached",
                "✂️ Monitor rules detached **api-orders** from [SLO Checkout]. It no longer matches any enabled monitor rule of this SLO.",
            ),
            (
                "MonitorRuleChanged",
                "⏸️ Disabled monitor rule **Production** on [SLO Checkout]. Monitors only this rule attached are detached.",
            ),
            (
                "MonitorsDetached",
                "✂️ Monitor rules detached **api-checkout** from [SLO Checkout]. It no longer matches any enabled monitor rule of this SLO.",
            ),
            (
                "MonitorRuleChanged",
                "🧩 Updated monitor rule **Production** on [SLO Checkout].",
            ),
            (
                "MonitorsAttached",
                "🔗 Monitor rules attached 4 monitors to [SLO Checkout]: **api-checkout**, **api-orders**, **other** and **web-shop**.",
            ),
            (
                "MonitorRuleRemoved",
                "🗑️ Removed monitor rule **Production** from [SLO Checkout]. Monitors only this rule attached are detached; monitors attached by hand, or matched by another enabled rule, stay.",
            ),
            (
                "MonitorsDetached",
                "✂️ Monitor rules detached 4 monitors from [SLO Checkout]: **api-checkout**, **api-orders**, **other** and **web-shop**.",
            ),
        ]
    );
    let details: String = sqlx::query_scalar(
        r#"SELECT "moreInformationInMarkdown" FROM "ServiceLevelObjectiveFeed"
           WHERE "serviceLevelObjectiveId" = $1 AND "feedInfoInMarkdown" LIKE '%Updated monitor rule%'"#,
    )
    .bind(slo)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(
        details,
        "- **Status:** Disabled → Enabled\n- **Match criteria (before):** Labels has any of \"Production\"\n- **Match criteria (now):** Type is \"Manual\" AND Name matches pattern \"\\*o\\*\""
    );
    Ok(())
}

/// The older list of labels, which older servers and forms still write, becomes the rule it
/// would be - and a rule deleted since does not come back with it.
#[tokio::test]
async fn an_slos_older_label_list_becomes_a_rule() -> TestResult {
    let site = ou_testkit::or_skip!(Site::start().await?);
    let (api, production) = (&site.api, site.production);
    let checkout = site.monitor("api-checkout", &[production]).await?;
    let slo = slo(&site, json!({ "monitorLabels": ids(&[production]) })).await?;
    let rules = || async {
        sqlx::query_as::<_, (Uuid, String)>(
            r#"SELECT "_id", "name" FROM "ServiceLevelObjectiveMonitorRule"
               WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(slo)
        .fetch_all(&api.pool)
        .await
    };
    let made = rules().await?;
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].1, "Auto-add monitors with labels");
    assert_eq!(
        measured(&site, slo).await?,
        [("api-checkout".to_string(), true)]
    );

    // Deleted, it stays gone, whatever an old form sends again.
    site.deleted(SLO_RULE, made[0].0).await?;
    site.edited(SLO, slo, json!({ "monitorLabels": ids(&[production]) }))
        .await?;
    assert_eq!(rules().await?, []);
    assert_eq!(measured(&site, slo).await?, []);

    // Another list is a wish of its own.
    site.edited(SLO, slo, json!({ "monitorLabels": ids(&[site.staging]) }))
        .await?;
    let made = rules().await?;
    assert_eq!(made.len(), 1);
    site.deleted(SLO_RULE, made[0].0).await?;

    // What an older server attached by the list since is kept when its monitor changes: the
    // list becomes its rule first.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "ServiceLevelObjectiveMonitorLabel" WHERE "serviceLevelObjectiveId" = '{slo}';
           INSERT INTO "ServiceLevelObjectiveMonitorLabel" ("serviceLevelObjectiveId", "labelId")
           VALUES ('{slo}', '{production}');
           INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ('{slo}', '{checkout}');
           INSERT INTO "ServiceLevelObjectiveAutoAddedMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ('{slo}', '{checkout}');"#
    )))
    .execute(&api.pool)
    .await?;
    site.edited(
        "monitor",
        checkout,
        json!({ "description": "The checkout" }),
    )
    .await?;
    assert_eq!(rules().await?.len(), 1);
    assert_eq!(
        measured(&site, slo).await?,
        [("api-checkout".to_string(), true)]
    );
    Ok(())
}

/// That the rules put these monitors on the page and in the SLO, and no others.
async fn assert_placed(site: &Site, slo: Uuid, names: &[&str]) -> TestResult {
    assert_eq!(site.by_rule().await?, names);
    let measured = measured(site, slo).await?;
    let measured: Vec<String> = measured.into_iter().map(|(name, _)| name).collect();
    assert_eq!(measured, names);
    Ok(())
}

#[tokio::test]
async fn a_monitor_stays_where_it_is_while_a_rules_pattern_has_no_answer() -> TestResult {
    let site = ou_testkit::or_skip!(Site::start().await?);
    let api = &site.api;
    // It has an answer for a short text. On the long one it is stopped.
    let pattern = "b(?=a)(?:a?){900}";
    let long = format!("b{}", "a".repeat(6_000));
    let slo = slo(&site, json!({})).await?;
    let rule_of = |column: &str, id: Uuid| {
        let mut rule = json!({
            "name": "Described", "isEnabled": true, "monitorDescriptionPattern": pattern,
        });
        rule[column] = json!(id);
        rule
    };
    let page_rule = api
        .added(PAGE_RULE, rule_of("statusPageId", site.page))
        .await?;
    let slo_rule = api
        .added(SLO_RULE, rule_of("serviceLevelObjectiveId", slo))
        .await?;
    let described = |name: &str, text: &str| {
        let data = json!({ "name": name, "monitorType": "Manual", "description": text });
        async move { api.added("monitor", data).await }
    };
    let matched = described("matched", "ba").await?;
    assert_placed(&site, slo, &["matched"]).await?;

    // No answer neither takes a monitor off nor puts one on: not when the monitor changes, and
    // not when the rule does, whose options what it put on follows.
    site.edited("monitor", matched, json!({ "description": long }))
        .await?;
    described("another", &long).await?;
    assert_placed(&site, slo, &["matched"]).await?;
    site.edited(PAGE_RULE, page_rule, json!({ "showUptimePercent": false }))
        .await?;
    site.edited(SLO_RULE, slo_rule, json!({ "name": "By description" }))
        .await?;
    assert_placed(&site, slo, &["matched"]).await?;
    let hidden: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageResource"
           WHERE NOT "showUptimePercent" AND "deletedAt" IS NULL"#,
    )
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(hidden, 1);

    site.edited("monitor", matched, json!({ "description": "down" }))
        .await?;
    assert_placed(&site, slo, &[]).await
}

/// A monitor added with no labels of its own, given one by a monitor label rule, still goes on
/// the status page and into the SLO whose monitor rules ask for that label: its label rules run
/// before they place it, as `MonitorService.onCreateSuccess` ran them (#14664).
#[tokio::test]
async fn a_label_a_monitor_rule_gives_places_the_new_monitor() -> TestResult {
    let site = ou_testkit::or_skip!(Site::start().await?);
    let (api, production) = (&site.api, site.production);
    let label_rule = json!({
        "name": "API monitors", "isEnabled": true, "monitorNamePattern": "^api-",
        "labelsToAdd": ids(&[production]),
    });
    api.added("monitor-label-rule", label_rule).await?;
    let page_rule = json!({
        "name": "Production", "statusPageId": site.page, "isEnabled": true,
        "monitorLabels": ids(&[production]),
    });
    api.added(PAGE_RULE, page_rule).await?;
    let slo = slo(&site, json!({})).await?;
    let slo_rule = json!({
        "name": "Production", "serviceLevelObjectiveId": slo, "isEnabled": true,
        "monitorLabels": ids(&[production]),
    });
    api.added(SLO_RULE, slo_rule).await?;

    let payments = site.monitor("api-payments", &[]).await?;

    let labelled: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "labelId" FROM "MonitorLabel" WHERE "monitorId" = $1"#)
            .bind(payments)
            .fetch_all(&api.pool)
            .await?;
    assert_eq!(labelled, vec![production]);
    assert_eq!(site.by_rule().await?, ["api-payments"]);
    assert_eq!(
        measured(&site, slo).await?,
        [("api-payments".to_string(), true)]
    );
    Ok(())
}

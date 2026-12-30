//! A data check says that it fails as soon as an alert of its monitor is open that everybody may
//! see, and that it passes once none is, however that came about (#20677).

use super::data_alerts_pg::row;
use super::on_call_world::{run_sql, Kind, OnCallWorld, Severity, State, TestResult, PROJECT};
use chrono::{DateTime, Utc};
use ou_db_pg::data_check_health::refresh_every_check;
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{find_table, InteractionProps};
use serde_json::{json, Value};
use uuid::Uuid;

const FAILING: (&str, i32) = ("Failing", 0);
const PASSING: (&str, i32) = ("Passing", 2);
const NO_ALERT: (&str, i32) = ("No Alert", 3);

/// A project with a table whose rows are checked.
struct Checked {
    w: OnCallWorld,
    store: Uuid,
    table: Uuid,
    status: Uuid,
    /// The workflows that wait for a check to change.
    told: ToldWorkflows,
}

impl Checked {
    /// `None` when there is no database to test on.
    async fn new() -> TestResult<Option<Self>> {
        let Some(w) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let status = json!({
            "name": "Operational", "slug": "operational", "color": "#22c55e", "priority": 1,
            "isOperationalState": true, "isOfflineState": false,
        });
        let status = row(&w.pool, "MonitorStatus", status).await?;
        let store = json!({ "name": "Warehouse", "storeKey": "warehouse", "kind": "PostgreSQL" });
        let store = row(&w.pool, "DataStore", store).await?;
        let table = json!({ "dataStoreId": store, "assetKey": "raw.rates", "name": "raw.rates" });
        let table = row(&w.pool, "DataAsset", table).await?;
        let told = ToldWorkflows::install(&w.pool);
        Ok(Some(Self {
            w,
            store,
            table,
            status,
            told,
        }))
    }

    /// A check that passed the last time it ran, and the monitor it alerts through.
    async fn check(&self, name: &str) -> TestResult<(Uuid, Uuid)> {
        let monitor = json!({
            "name": name, "slug": Uuid::new_v4(), "monitorType": "Metrics",
            "currentMonitorStatusId": self.status,
        });
        let monitor = row(&self.w.pool, "Monitor", monitor).await?;
        let check = json!({
            "dataAssetId": self.table, "dataStoreId": self.store, "name": name,
            "checkType": "Null Percent", "isEnabled": true, "monitorId": monitor,
            "lastRunAt": Utc::now(), "lastRunStatus": "Ran", "health": "Passing", "healthRank": 2,
        });
        Ok((row(&self.w.pool, "DataCheck", check).await?, monitor))
    }

    /// Opens an alert of `monitor`.
    async fn open(&self, monitor: Uuid) -> TestResult<Uuid> {
        let alert = json!({
            "projectId": PROJECT, "title": "Rates without a currency", "monitorId": monitor,
            "alertSeverityId": Kind::Alert.severity(Severity::Critical),
        });
        self.w.create_row("Alert", alert).await
    }

    /// Moves a record to `state`, and waits for what that sets off.
    async fn move_to(&self, kind: Kind, record: Uuid, state: State) -> TestResult {
        let root = InteractionProps::root();
        self.w.move_to(kind, record, state, &root).await?;
        self.w.settle().await;
        Ok(())
    }

    async fn assert_stand(&self, checks: &[(Uuid, (&str, i32))], after: &str) -> TestResult {
        for (check, (health, rank)) in checks {
            let kept: (Option<String>, Option<i32>) = sqlx::query_as(
                r#"SELECT "health", "healthRank" FROM "DataCheck" WHERE "_id" = $1"#,
            )
            .bind(check)
            .fetch_one(&self.w.pool)
            .await?;
            assert_eq!(kept, (Some((*health).to_string()), Some(*rank)), "{after}");
        }
        Ok(())
    }

    /// When the health of `check` last changed.
    async fn changed_at(&self, check: Uuid) -> TestResult<Option<DateTime<Utc>>> {
        let at =
            sqlx::query_scalar(r#"SELECT "healthChangedAt" FROM "DataCheck" WHERE "_id" = $1"#);
        Ok(at.bind(check).fetch_one(&self.w.pool).await?)
    }

    /// What the workflows of `check` heard of it, in turn.
    fn heard_of(&self, check: Uuid) -> Vec<Value> {
        let news = self.told.news("DataCheck").into_iter();
        news.filter(|(id, _)| *id == check.to_string())
            .map(|(_, columns)| columns["health"].clone())
            .collect()
    }
}

/// It fails when an alert of its monitor opens, and passes when the last one that everybody may see
/// is over. The check next to it stands as it did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_fails_while_an_alert_of_its_monitor_is_open() -> TestResult {
    let c = ou_testkit::or_skip!(Checked::new().await?);
    let (rates, of_rates) = c.check("No empty rates").await?;
    let (stock, of_stock) = c.check("No negative stock").await?;

    let first = c.open(of_rates).await?;
    c.assert_stand(&[(rates, FAILING), (stock, PASSING)], "opened")
        .await?;
    c.move_to(Kind::Alert, first, State::Acknowledged).await?;
    c.assert_stand(&[(rates, FAILING)], "acknowledged").await?;
    let second = c.open(of_rates).await?;
    c.move_to(Kind::Alert, first, State::Resolved).await?;
    c.assert_stand(&[(rates, FAILING)], "one of two resolved")
        .await?;

    // What not everybody may know of is not said by the check either.
    c.w.change("Alert", second, json!({ "isPrivate": true }))
        .await?;
    c.assert_stand(&[(rates, PASSING)], "made private").await?;
    c.w.change("Alert", second, json!({ "isPrivate": false }))
        .await?;
    c.assert_stand(&[(rates, FAILING)], "made public").await?;

    c.w.change("Alert", second, json!({ "monitorId": of_stock }))
        .await?;
    c.assert_stand(&[(rates, PASSING), (stock, FAILING)], "moved")
        .await?;
    c.w.change("Alert", second, json!({ "title": "Stock below zero" }))
        .await?;
    c.w.delete("Alert", second).await?;
    c.assert_stand(&[(rates, PASSING), (stock, PASSING)], "deleted")
        .await?;

    let third = c.open(of_stock).await?;
    c.assert_stand(&[(stock, FAILING)], "opened again").await?;
    let alerts = find_table("Alert").ok_or("no such table")?;
    let root = InteractionProps::root();
    c.w.service
        .delete_one_by_id(alerts, third, true, &root)
        .await?;
    c.assert_stand(&[(stock, PASSING)], "deleted for good")
        .await?;

    // Its workflows start once for each change, and for nothing else.
    let twice = ["Failing", "Passing", "Failing", "Passing"];
    assert_eq!(c.heard_of(rates), twice);
    assert_eq!(c.heard_of(stock), twice);
    Ok(())
}

/// When its health last changed is kept with it, by which a dismissed issue about it is told of
/// again (#14495): a second alert, while it fails already, changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_keeps_when_its_health_last_changed() -> TestResult {
    let c = ou_testkit::or_skip!(Checked::new().await?);
    let (rates, of_rates) = c.check("No empty rates").await?;
    assert_eq!(c.changed_at(rates).await?, None);

    let first = c.open(of_rates).await?;
    let failing_since = c.changed_at(rates).await?;
    assert!(failing_since.is_some());
    let second = c.open(of_rates).await?;
    c.move_to(Kind::Alert, first, State::Resolved).await?;
    assert_eq!(c.changed_at(rates).await?, failing_since);

    c.move_to(Kind::Alert, second, State::Resolved).await?;
    assert!(c.changed_at(rates).await? > failing_since);
    Ok(())
}

/// An alert that moves along with its episode, or with the incident it is linked to, moves its
/// check as one does that somebody moves by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_passes_when_its_alert_is_resolved_along_with_another_record() -> TestResult {
    let c = ou_testkit::or_skip!(Checked::new().await?);
    let resolves = format!(
        r#"UPDATE "Project" SET "resolveLinkedAlertsWhenIncidentResolved" = true
           WHERE "_id" = '{PROJECT}'"#
    );
    run_sql(&c.w.pool, resolves).await?;
    let (rates, of_rates) = c.check("No empty rates").await?;
    let (stock, of_stock) = c.check("No negative stock").await?;

    let alert = c.open(of_rates).await?;
    let episode = c.w.open_episode_of(Kind::Alert, &[alert], &[]).await?;
    let alert = c.open(of_stock).await?;
    let incident = c.w.open(Kind::Incident, Severity::Critical, &[]).await?;
    let link = json!({ "projectId": PROJECT, "incidentId": incident, "alertId": alert });
    c.w.create_row("IncidentAlert", link).await?;
    c.assert_stand(&[(rates, FAILING), (stock, FAILING)], "opened")
        .await?;

    c.move_to(Kind::AlertEpisode, episode, State::Resolved)
        .await?;
    c.assert_stand(&[(rates, PASSING), (stock, FAILING)], "the episode")
        .await?;
    c.move_to(Kind::Incident, incident, State::Resolved).await?;
    c.assert_stand(&[(rates, PASSING), (stock, PASSING)], "the incident")
        .await?;
    Ok(())
}

/// A check whose monitor somebody deletes has no alert any more, and says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_says_that_it_has_no_alert_once_its_monitor_is_deleted() -> TestResult {
    let c = ou_testkit::or_skip!(Checked::new().await?);
    let (rates, of_rates) = c.check("No empty rates").await?;
    let (stock, _) = c.check("No negative stock").await?;
    c.open(of_rates).await?;
    c.assert_stand(&[(rates, FAILING)], "opened").await?;

    c.w.delete("Monitor", of_rates).await?;
    c.assert_stand(&[(rates, NO_ALERT), (stock, PASSING)], "deleted")
        .await?;
    assert_eq!(c.heard_of(rates), ["Failing", "No Alert"]);
    Ok(())
}

/// An alert in a state of the project's own is open while that state stands above the resolved one,
/// so its check goes along when the project's states change places.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_follows_the_place_of_the_state_its_alert_is_in() -> TestResult {
    let c = ou_testkit::or_skip!(Checked::new().await?);
    let (rates, of_rates) = c.check("No empty rates").await?;
    let (stock, of_stock) = c.check("No negative stock").await?;
    let resolved = Kind::Alert.state(State::Resolved);
    // Without a number, as Settings creates one: the server puts it right above the resolved state.
    let waiting =
        json!({ "projectId": PROJECT, "name": "Waiting for the bank", "color": "#0ea5e9" });
    let waiting = c.w.create_row("AlertState", waiting).await?;

    let alert = c.open(of_rates).await?;
    let to_waiting = json!({ "currentAlertStateId": waiting });
    c.w.change("Alert", alert, to_waiting).await?;
    c.open(of_stock).await?;
    c.assert_stand(&[(rates, FAILING), (stock, FAILING)], "above Resolved")
        .await?;

    let states = find_table("AlertState").ok_or("no such table")?;
    let root = InteractionProps::root();
    let past_resolved = c.w.service.move_in_list(states, waiting, resolved, &root);
    assert!(!past_resolved.await?.changed_rows.is_empty());
    c.assert_stand(&[(rates, PASSING), (stock, FAILING)], "below Resolved")
        .await?;
    let back = c.w.service.move_in_list(states, waiting, resolved, &root);
    assert!(!back.await?.changed_rows.is_empty());
    c.assert_stand(&[(rates, FAILING), (stock, FAILING)], "above again")
        .await?;

    c.w.change("AlertState", waiting, json!({ "order": 9 }))
        .await?;
    c.assert_stand(&[(rates, PASSING), (stock, FAILING)], "given a number")
        .await?;
    c.w.change("AlertState", waiting, json!({ "order": 4 }))
        .await?;
    c.assert_stand(&[(rates, FAILING)], "above once more")
        .await?;

    // Of two resolved states, as older projects may have, the upper one counts.
    let upper = Kind::Alert.state(State::Investigating);
    c.w.change("AlertState", upper, json!({ "isResolvedState": true }))
        .await?;
    c.assert_stand(&[(rates, PASSING), (stock, FAILING)], "below a second one")
        .await?;
    Ok(())
}

/// Servers before 19.0 left a check as it stood when somebody resolved its alert, until it next
/// ran. An upgrade sets those right, and leaves the others alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upgrade_sets_right_the_checks_that_did_not_follow_their_alerts() -> TestResult {
    let c = ou_testkit::or_skip!(Checked::new().await?);
    let (rates, _) = c.check("No empty rates").await?;
    let (stock, of_stock) = c.check("No negative stock").await?;
    let (prices, of_prices) = c.check("No empty prices").await?;
    c.open(of_stock).await?;
    c.open(of_prices).await?;
    let swapped = format!(
        r#"UPDATE "DataCheck" SET "health" = left_as.health, "healthRank" = left_as.rank
           FROM (VALUES ('{rates}'::uuid, 'Failing', 0), ('{stock}', 'Passing', 2))
             AS left_as(id, health, rank)
           WHERE "_id" = left_as.id"#
    );
    run_sql(&c.w.pool, swapped).await?;
    c.assert_stand(&[(rates, FAILING), (stock, PASSING)], "left so")
        .await?;

    assert_eq!(refresh_every_check(&c.w.pool).await?, 2);
    let all = [(rates, PASSING), (stock, FAILING), (prices, FAILING)];
    c.assert_stand(&all, "upgraded").await?;
    assert_eq!(refresh_every_check(&c.w.pool).await?, 0);
    Ok(())
}

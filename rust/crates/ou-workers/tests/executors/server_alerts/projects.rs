//! A project of another OneUptime as an alert destination: what is open there once people resolved
//! its alerts by hand, and what is opened when its severities, its label or its on-call policy are
//! archived, or the key may not do everything.

use super::*;

/// What is wrong with the server.
const STOPPED: &str = "self-heartbeat-not-taken";
/// A day, in minutes.
const DAY: i64 = 24 * 60;
/// Where a list of alerts, and a move of one, is asked for.
const READING_ALERTS: &str = "alert/get-list";
const MOVING_ALERTS: &str = "alert-state-timeline";

/// Where an alert stands in its project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    Open,
    Resolved,
    /// In a state of the project's own, after its resolved one.
    Closed,
    Deleted,
}

/// The project, answering the server as OneUptime's API does.
#[derive(Debug, Clone)]
pub(super) struct Project {
    /// Its alerts as they were asked for, and where each stands now.
    alerts: Vec<(Value, Stands)>,
    /// Its most severe alert severity is archived.
    is_critical_archived: bool,
    /// Its label `oneuptime-server`, when it has one: whether that is archived.
    label: Option<bool>,
    /// Its on-call policy, when it has it still: whether that is archived.
    policy: Option<bool>,
    /// The requests the key has no permission for.
    refuses: &'static [&'static str],
    /// It is from before severities, labels and policies could be archived.
    is_older: bool,
}

/// One that has the policy its alerts start, and takes everything asked of it.
impl Default for Project {
    fn default() -> Self {
        Self {
            alerts: Vec::new(),
            is_critical_archived: false,
            label: None,
            policy: Some(false),
            refuses: &[],
            is_older: false,
        }
    }
}

fn refused(status: StatusCode, said: &str) -> (StatusCode, Value) {
    (status, json!({"message": said, "error": said}))
}

fn listed(record: Option<Value>) -> (StatusCode, Value) {
    (StatusCode::OK, json!({"data": Vec::from_iter(record)}))
}

impl Project {
    /// The on-call policy its alerts should start was deleted.
    pub(super) fn without_its_policy() -> Self {
        Self {
            policy: None,
            ..Self::default()
        }
    }

    pub(super) fn answer(&mut self, received: &Received) -> (StatusCode, Value) {
        let (query, data) = (&received.body["query"], &received.body["data"]);
        let route = received.path.trim_start_matches("/api/");
        if self.refuses.contains(&route) {
            return refused(
                StatusCode::UNPROCESSABLE_ENTITY,
                "You do not have permission to do this.",
            );
        }
        let is_archived_left_out = query["isArchived"] == json!(false);
        if is_archived_left_out && self.is_older {
            return refused(
                StatusCode::BAD_REQUEST,
                "Invalid column on Label - isArchived. Column does not exist.",
            );
        }
        let find = |id: &str, is_archived: Option<bool>| {
            let is_found = is_archived.is_some_and(|archived| !(archived && is_archived_left_out));
            listed(is_found.then(|| json!({"_id": id})))
        };
        match route {
            "alert-severity/get-list" if self.is_critical_archived && is_archived_left_out => {
                listed(Some(json!({"_id": "major", "order": 2})))
            }
            "alert-severity/get-list" => listed(Some(json!({"_id": "critical", "order": 1}))),
            "label/get-list" => find("the-label", self.label),
            "label" if self.label.is_some() => refused(
                StatusCode::BAD_REQUEST,
                "An archived label is already called \"oneuptime-server\". Unarchive it in Project Settings > Labels, or choose another name.",
            ),
            "label" => {
                self.label = Some(false);
                (StatusCode::OK, json!({"_id": "the-label"}))
            }
            "on-call-duty-policy/get-list" => find("the-policy", self.policy),
            "alert" => {
                self.alerts.push((data.clone(), Stands::Open));
                let id = json!({"_type": "ObjectID", "value": self.alerts.len().to_string()});
                (StatusCode::OK, json!({"_id": id}))
            }
            READING_ALERTS => listed(match self.stands(&query["_id"]) {
                Stands::Open => Some(json!({"currentAlertState": {"_id": "created", "isResolvedState": false, "order": 1}})),
                Stands::Resolved => Some(json!({"currentAlertState": {"_id": "resolved", "isResolvedState": true, "order": 3}})),
                Stands::Closed => Some(json!({"currentAlertState": {"_id": "closed", "isResolvedState": false, "order": 4}})),
                Stands::Deleted => None,
            }),
            "alert-state/get-list" => listed(Some(json!({"_id": "resolved", "order": 3}))),
            MOVING_ALERTS => self.resolve(&data["alertId"]),
            _ => refused(StatusCode::NOT_FOUND, "Not found"),
        }
    }

    fn place_of(id: &Value) -> usize {
        id.as_str()
            .and_then(|id| id.parse::<usize>().ok())
            .map_or(usize::MAX, |number| number - 1)
    }

    fn stands(&self, id: &Value) -> Stands {
        self.alerts
            .get(Self::place_of(id))
            .map_or(Stands::Deleted, |(_, stands)| *stands)
    }

    fn resolve(&mut self, id: &Value) -> (StatusCode, Value) {
        let said = match self.stands(id) {
            Stands::Open => {
                self.alerts[Self::place_of(id)].1 = Stands::Resolved;
                return (StatusCode::OK, json!({"_id": "moved"}));
            }
            Stands::Resolved => "Alert state cannot be same as previous state.",
            Stands::Closed => "Alert cannot transition to Resolved state from Closed state because Resolved is before Closed in the order of alert states.",
            Stands::Deleted => "This alert state timeline references records that are not in this project: Alert.",
        };
        refused(StatusCode::BAD_REQUEST, said)
    }
}

/// A server whose outage notifications go to the project, and to the email of its master admin
/// when the project does not take them.
struct Server {
    pool: PgPool,
    deps: ExecutorDeps,
    destination: ServerAlertDestination,
    sender: ServerAlertDestinationSender,
    senders: KeptSenders,
    project: Arc<Mutex<Project>>,
    began: chrono::DateTime<Utc>,
}

impl Server {
    async fn telling(project: Project, pool: &PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let (receiver, base) = stand_in().await?;
        let project = Arc::new(Mutex::new(project));
        let answering = Arc::clone(&project);
        receiver.answer_with(move |received| answering.lock().answer(received));
        let entry = json!({
            "id": "project", "kind": "remoteOneUptime", "name": "Cloud", "url": base,
            "key": "project-api-key", "onCallPolicyId": "the-policy",
        });
        create_master_admin(pool, "admin@example.com").await?;
        server_email(pool).await?;
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "serverAlertDestinations" = $2, "disablePushNotifications" = TRUE
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(json!([entry]).to_string())
        .execute(pool)
        .await?;
        let deps = server(pool, &Arc::new(Mailbox::default()));
        Ok(Self {
            pool: pool.clone(),
            destination: destination(entry)?,
            sender: sender(&deps, &base),
            deps,
            senders: KeptSenders::default(),
            project,
            began: Utc::now(),
        })
    }

    /// The server's look at itself `minute` minutes in: two checks found `wrong`, and it tells.
    async fn looks(&self, minute: i64, wrong: &[&str]) -> TestResult {
        let at = self.began + Duration::minutes(minute);
        for at in [at, at + Duration::minutes(5)] {
            record_check(&self.pool, &check(at, wrong)).await?;
        }
        let now = at + Duration::minutes(6);
        tell(&self.deps, &self.senders, &self.sender, now).await?;
        Ok(())
    }

    async fn send_test(&self) -> Value {
        self.sender
            .send_test(
                &self.destination,
                "status.example.com",
                &links(),
                self.began,
            )
            .await
            .to_json()
    }

    /// Where the project's alerts stand, the first one first.
    fn alerts(&self) -> Vec<Stands> {
        let project = self.project.lock();
        project.alerts.iter().map(|(_, stands)| *stands).collect()
    }

    /// Somebody moves the project's newest alert by hand.
    fn moved_by_hand(&self, to: Stands) {
        if let Some((_, stands)) = self.project.lock().alerts.last_mut() {
            *stands = to;
        }
    }

    /// What the server takes for open in the project: the alert, and whether it is still to be
    /// resolved.
    async fn has_open(&self) -> Result<Vec<(String, bool)>, sqlx::Error> {
        let state = server_alert_state(&self.pool).await?;
        let open = state["destinations"]["project"].as_object();
        Ok(open
            .into_iter()
            .flat_map(|open| open.values())
            .map(|one| {
                let alert = one["alertId"].as_str().unwrap_or_default().to_string();
                (alert, one["isResolvePending"] == json!(true))
            })
            .collect())
    }

    fn admins_emailed(&self) -> usize {
        self.senders.emails.lock().len()
    }
}

#[tokio::test]
async fn the_next_outage_opens_an_alert_also_when_somebody_resolved_the_last_one_by_hand(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::telling(Project::default(), &pool).await?;
    server.looks(0, &[STOPPED]).await?;
    assert_eq!(server.alerts(), [Stands::Open]);
    for (round, by_hand) in (1..).zip([Stands::Resolved, Stands::Closed, Stands::Deleted]) {
        server.moved_by_hand(by_hand);
        server.looks(round * 240, &[]).await?;
        // It is over there too, so the server lets go of it.
        assert_eq!(server.has_open().await?, [], "{by_hand:?}");
        assert_eq!(server.alerts().last(), Some(&by_hand));

        server.looks(round * 240 + 120, &[STOPPED]).await?;
        assert_eq!(server.alerts().last(), Some(&Stands::Open), "{by_hand:?}");
        let newest = server.alerts().len().to_string();
        assert_eq!(server.has_open().await?, [(newest, false)], "{by_hand:?}");
    }
    assert_eq!(server.alerts().len(), 4);
    assert_eq!(server.admins_emailed(), 0);
    Ok(())
}

#[tokio::test]
async fn what_goes_on_after_its_alert_was_resolved_by_hand_has_a_new_one_with_the_next_reminder(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::telling(Project::default(), &pool).await?;
    server.looks(0, &[STOPPED]).await?;
    // A reminder of an alert that is open opens none beside it.
    server.looks(DAY, &[STOPPED]).await?;
    assert_eq!(server.alerts(), [Stands::Open]);

    server.moved_by_hand(Stands::Resolved);
    server.looks(DAY + 180, &[STOPPED]).await?;
    assert_eq!(server.alerts(), [Stands::Resolved]);
    server.looks(2 * DAY, &[STOPPED]).await?;
    assert_eq!(server.alerts(), [Stands::Resolved, Stands::Open]);
    assert_eq!(server.has_open().await?, [("2".to_string(), false)]);

    server.looks(2 * DAY + 180, &[]).await?;
    assert_eq!(server.alerts(), [Stands::Resolved, Stands::Resolved]);
    assert_eq!(server.has_open().await?, []);
    assert_eq!(server.admins_emailed(), 0);
    Ok(())
}

/// Earlier versions tried to resolve such an alert again at every look, for good.
#[tokio::test]
async fn an_alert_that_was_to_be_resolved_and_is_over_is_let_go_at_the_next_look() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::telling(Project::default(), &pool).await?;
    server.looks(0, &[STOPPED]).await?;
    server.moved_by_hand(Stands::Resolved);
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverAlertState" = jsonb_set("serverAlertState", $2, 'true')
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(["destinations", "project", STOPPED, "isResolvePending"])
    .execute(&pool)
    .await?;
    assert_eq!(server.has_open().await?, [("1".to_string(), true)]);

    server.looks(120, &[]).await?;
    assert_eq!(server.has_open().await?, []);
    assert_eq!(server.alerts(), [Stands::Resolved]);
    Ok(())
}

#[tokio::test]
async fn a_key_that_may_not_read_alerts_opens_no_second_one_and_the_admins_are_emailed(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project {
        refuses: &[READING_ALERTS],
        ..Project::default()
    };
    let server = Server::telling(project, &pool).await?;
    server.looks(0, &[STOPPED]).await?;
    assert_eq!(server.admins_emailed(), 0);

    // Whether somebody resolved it cannot be known, so the reminder goes to the admins too.
    server.looks(DAY, &[STOPPED]).await?;
    assert_eq!(server.alerts(), [Stands::Open]);
    assert_eq!(server.admins_emailed(), 1);

    // The project says itself that the alert was resolved.
    server.moved_by_hand(Stands::Resolved);
    server.looks(DAY + 180, &[]).await?;
    assert_eq!(server.has_open().await?, []);
    server.looks(DAY + 360, &[STOPPED]).await?;
    assert_eq!(server.alerts(), [Stands::Resolved, Stands::Open]);
    Ok(())
}

#[tokio::test]
async fn a_key_that_may_only_open_alerts_opens_one_for_each_outage() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project {
        refuses: &[READING_ALERTS, MOVING_ALERTS],
        ..Project::default()
    };
    let server = Server::telling(project, &pool).await?;
    server.looks(0, &[STOPPED]).await?;
    server.looks(120, &[]).await?;
    assert_eq!(server.has_open().await?, [("1".to_string(), true)]);
    // That it is over was not taken: the admins hear it by email.
    assert_eq!(server.admins_emailed(), 1);

    server.looks(240, &[STOPPED]).await?;
    assert_eq!(server.alerts(), [Stands::Open, Stands::Open]);
    assert_eq!(server.has_open().await?, [("2".to_string(), false)]);
    Ok(())
}

#[tokio::test]
async fn an_alert_is_opened_at_the_most_severe_severity_that_is_not_archived() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project {
        is_critical_archived: true,
        ..Project::default()
    };
    let server = Server::telling(project, &pool).await?;
    let took = json!({"took": true, "said": null});
    assert_eq!(server.send_test().await, took);
    // One from before a severity could be archived is asked again, for the first of all.
    let alerts = server.project.lock().alerts.clone();
    *server.project.lock() = Project {
        is_older: true,
        label: Some(false),
        alerts,
        ..Project::default()
    };
    assert_eq!(server.send_test().await, took);

    let alerts = server.project.lock().alerts.clone();
    let severities: Vec<&Value> = alerts
        .iter()
        .map(|(alert, _)| &alert["alertSeverityId"])
        .collect();
    assert_eq!(severities, ["major", "critical"]);
    for (alert, stands) in &alerts {
        assert_eq!(alert["labels"], json!([{"_id": "the-label"}]));
        assert_eq!(alert["onCallDutyPolicies"], json!([{"_id": "the-policy"}]));
        assert_eq!(*stands, Stands::Resolved);
    }
    Ok(())
}

const NO_LABEL: &str = "The alert was opened without the label oneuptime-server: The receiver answered 422: You do not have permission to do this.";
const ARCHIVED_LABEL: &str = "The alert was opened without the label oneuptime-server: The receiver answered 400: An archived label is already called \"oneuptime-server\". Unarchive it in Project Settings > Labels, or choose another name.";
const NO_POLICY: &str = "The alert was opened without its on-call policy, which is archived or no longer in the project.";

#[tokio::test]
async fn what_an_alert_had_to_open_without_is_said_and_the_admins_are_emailed_too() -> TestResult {
    let whole = Project::default();
    let without_label = Project {
        refuses: &["label"],
        ..whole.clone()
    };
    let label_archived = Project {
        label: Some(true),
        ..whole.clone()
    };
    let policy_archived = Project {
        policy: Some(true),
        ..whole.clone()
    };
    let neither = Project {
        policy: None,
        ..without_label.clone()
    };
    for (project, said, has_label, has_policy) in [
        (whole, None, true, true),
        (without_label, Some(NO_LABEL.to_string()), false, true),
        (
            label_archived,
            Some(ARCHIVED_LABEL.to_string()),
            false,
            true,
        ),
        (policy_archived, Some(NO_POLICY.to_string()), true, false),
        (
            neither,
            Some(format!("{NO_LABEL} {NO_POLICY}")),
            false,
            false,
        ),
    ] {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let server = Server::telling(project, &pool).await?;
        assert_eq!(
            server.send_test().await,
            json!({"took": true, "said": said})
        );
        assert_eq!(server.alerts(), [Stands::Resolved], "{said:?}");

        server.looks(0, &[STOPPED]).await?;
        let alerts = server.project.lock().alerts.clone();
        assert_eq!(alerts.len(), 2, "{said:?}");
        for (alert, _) in &alerts {
            assert_eq!(alert.get("labels").is_some(), has_label, "{alert}");
            assert_eq!(
                alert.get("onCallDutyPolicies").is_some(),
                has_policy,
                "{alert}"
            );
        }
        // Such an alert may page nobody. It is open all the same, and not opened again.
        assert_eq!(
            server.admins_emailed(),
            usize::from(said.is_some()),
            "{said:?}"
        );
        server.looks(DAY, &[STOPPED]).await?;
        assert_eq!(
            server.alerts(),
            [Stands::Resolved, Stands::Open],
            "{said:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_address_that_is_no_oneuptime_opens_nothing_and_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (_receiver, base) = stand_in().await?;
    let remote = destination(json!({
        "id": "remote", "kind": "remoteOneUptime", "name": "Cloud", "url": base, "key": "k",
    }))?;
    let result = sender(&deps, &base)
        .send_test(&remote, "status.example.com", &links(), Utc::now())
        .await;
    assert_eq!(
        result.to_json(),
        json!({"took": false, "said": "The address did not answer as a OneUptime does."})
    );
    Ok(())
}

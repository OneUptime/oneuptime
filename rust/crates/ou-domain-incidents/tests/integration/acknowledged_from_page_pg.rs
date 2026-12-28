//! A page is answered in many places: from its email's link, a push, a key on its call, the
//! record's page in the Dashboard and the apps, a custom channel, a button in a chat. Each of
//! them acknowledges the record as the Dashboard's Acknowledge does, so all that follows an
//! acknowledgement follows (#16915).

use crate::failed_starts_pg::open;
use crate::on_call_world::{
    run_sql, signed_in, without_links, Kind, OnCallWorld, Page, Severity, State, TestResult, ADA,
    BOB, CAT, DAN, FAY, PROJECT, SECRET, TEAM,
};
use crate::teams_government_pages_pg::worker_sends_what_is_due;
use axum::body::{to_bytes, Body};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::InteractionProps;
use ou_domain_incidents::call_keypad::{DomainKeypadAnswers, NOTIFICATION_ACKNOWLEDGED_MESSAGE};
use ou_domain_incidents::custom_channel_actions::CustomChannelActionResult;
use ou_domain_incidents::domain_jobs::check_sla_breaches;
use ou_domain_incidents::link_pages::handle_acknowledge_post;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::page_links::{
    is_valid_page_link_token, sign_page_link_token, PAGE_LINK_TOKEN_PARAM,
};
use ou_notifications::chat_members::{ChatMember, ChatRefusal};
use ou_notifications::chat_record_moves::{RecordMove, RecordMoves};
use ou_notifications::on_call_answers::{OnCallKeypadAnswers, OnCallKeypadAnswersRelay};
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_notifications::slack::SlackClient;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

/// The Incident Commander, the project's primary role.
const COMMANDER: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6601);
const SLACK_TEAM: &str = "T0ACME";
const SLACK_SECRET: &str = "slack-signing-secret";

/// The places a page is answered in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// The button on the page that the link of an email or a text opens.
    Link,
    /// The button of a push.
    Push,
    /// 1, pressed on the call.
    Keypad,
    /// The record's page in the Dashboard and the apps.
    RecordPage,
    /// The action link of a custom channel.
    CustomChannel,
    /// The button of the record's message in Slack.
    Slack,
    /// The button of its card in Microsoft Teams.
    Teams,
}

impl Way {
    const ALL: [Self; 7] = [
        Self::Link,
        Self::Push,
        Self::Keypad,
        Self::RecordPage,
        Self::CustomChannel,
        Self::Slack,
        Self::Teams,
    ];
}

const fn acknowledge_action(kind: Kind) -> &'static str {
    match kind {
        Kind::Incident => "AcknowledgeIncident",
        Kind::Alert => "AcknowledgeAlert",
        Kind::IncidentEpisode => "AcknowledgeIncidentEpisode",
        Kind::AlertEpisode => "AcknowledgeAlertEpisode",
    }
}

/// A world whose project is connected to Slack, as each of its members is, and has an Incident
/// Commander.
async fn world() -> TestResult<Option<OnCallWorld>> {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(None);
    };
    w.create_row(
        "WorkspaceProjectAuthToken",
        json!({
            "projectId": PROJECT,
            "workspaceType": "Slack",
            "workspaceProjectId": SLACK_TEAM,
            "authToken": "xoxb-acme",
            "miscData": {},
        }),
    )
    .await?;
    let mut sql = format!(
        r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color",
               "isPrimaryRole", "isDeleteable", "canAssignMultipleUsers")
           VALUES ('{COMMANDER}', 1, '{PROJECT}', 'Incident Commander', 'commander', '#8b5cf6',
               true, false, false);
           INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission")
           VALUES (1, '{PROJECT}', '{TEAM}', 'ProjectOwner');"#
    );
    for person in [ADA, BOB, CAT, DAN, FAY] {
        sql.push_str(&format!(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("version", "projectId", "userId",
                   "workspaceType", "workspaceUserId", "authToken", "miscData")
               VALUES (1, '{PROJECT}', '{person}', 'Slack', 'U-{person}', 'xoxp', '{{}}');"#
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&w.pool)
        .await?;
    Ok(Some(w))
}

/// `person` presses Acknowledge for their page about the record.
async fn answer(w: &OnCallWorld, way: Way, kind: Kind, record: Uuid, person: Uuid) -> TestResult {
    answer_expecting(
        w,
        way,
        kind,
        record,
        person,
        CustomChannelActionResult::Acknowledged,
    )
    .await
}

/// `person` presses Acknowledge for their page about the record, expecting `custom_result` when
/// pressing in a custom channel.
async fn answer_expecting(
    w: &OnCallWorld,
    way: Way,
    kind: Kind,
    record: Uuid,
    person: Uuid,
    custom_result: CustomChannelActionResult,
) -> TestResult {
    let page = w.notification_of(kind, record, person).await?;
    match way {
        Way::Link | Way::Push => press_link(w, page, way == Way::Push).await,
        Way::Keypad => {
            let domain = DomainKeypadAnswers::new(w.state());
            let answered = domain
                .acknowledge(page, &["Sent"], NOTIFICATION_ACKNOWLEDGED_MESSAGE)
                .await?;
            assert!(answered, "the key acknowledged the page");
            Ok(())
        }
        Way::RecordPage => {
            let path = format!("/on-call-page/acknowledge/{}/{record}", kind.slug());
            let answered = w.request(person, Method::POST, &path).await?;
            assert_eq!(answered, json!({ "acknowledged": 1 }));
            Ok(())
        }
        Way::CustomChannel => {
            let answered = w.press_in_custom_channel(page, "acknowledge").await?;
            assert_eq!(answered.result, custom_result);
            Ok(())
        }
        Way::Slack => press_in_slack(w, person, acknowledge_action(kind), record).await,
        Way::Teams => press_in_teams(w, person, acknowledge_action(kind), record).await,
    }
}

async fn press_link(w: &OnCallWorld, page: Uuid, is_push: bool) -> TestResult {
    let id = page.to_string();
    let token = sign_page_link_token(SECRET, &id, Utc::now()).ok_or("no token")?;
    let fields = HashMap::from([(PAGE_LINK_TOKEN_PARAM.to_string(), token)]);
    let mut headers = HeaderMap::new();
    if is_push {
        headers.insert("content-type", HeaderValue::from_static("application/json"));
    }
    let answered = handle_acknowledge_post(&w.state(), &id, &headers, &fields).await?;
    assert_eq!(answered.status(), StatusCode::OK);
    if is_push {
        let body = to_bytes(answered.into_body(), usize::MAX).await?;
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(body["acknowledged"], true, "{body}");
    }
    Ok(())
}

/// What the server hands the chats and the calls: the domain's answers.
fn answers(w: &OnCallWorld) -> OnCallKeypadAnswersRelay {
    let answers = OnCallKeypadAnswersRelay::default();
    answers.fill(Arc::new(DomainKeypadAnswers::new(w.state())));
    answers
}

/// `person` presses a button in Slack, whose request Slack signs.
async fn press_in_slack(w: &OnCallWorld, person: Uuid, action: &str, record: Uuid) -> TestResult {
    let state = NotificationRouterState {
        slack_signing_secret: Some(SLACK_SECRET.to_string()),
        // Nobody listens there.
        slack_client: Some(Arc::new(SlackClient::new("http://127.0.0.1:9", false))),
        keypad_answers: answers(w),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(w.pool.clone(), Arc::clone(&w.service), None);
    let payload = json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": format!("U-{person}") },
        "trigger_id": Uuid::new_v4(),
        "actions": [{ "action_id": action, "value": record }],
    });
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("payload", &payload.to_string())
        .finish();
    let sent_at = Utc::now().timestamp();
    let mut signature = Hmac::<Sha256>::new_from_slice(SLACK_SECRET.as_bytes())?;
    signature.update(format!("v0:{sent_at}:{body}").as_bytes());
    let signature = hex::encode(signature.finalize().into_bytes());
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/slack/actions")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-slack-request-timestamp", sent_at.to_string())
        .header("x-slack-signature", format!("v0={signature}"))
        .body(Body::from(body))?;
    let answered = notification_router(Arc::new(state))
        .oneshot(request)
        .await?;
    assert_eq!(answered.status(), StatusCode::OK);
    ou_notifications::router::finish_slack_background_actions().await;
    Ok(())
}

/// `person` presses a button in Microsoft Teams: what its handler, and those of Mattermost and
/// Matrix, do with the press.
async fn press_in_teams(w: &OnCallWorld, person: Uuid, action: &str, record: Uuid) -> TestResult {
    let member = ChatMember {
        project_id: PROJECT,
        user_id: person,
        props: signed_in(person),
    };
    let moves = RecordMoves {
        pool: &w.pool,
        service: &w.service,
        answers: &answers(w),
        base_url: None,
    };
    let button = RecordMove::of_action(action).ok_or("no such button")?;
    // What they are told of it is the chat's to say.
    moves
        .run(&member, &button, record, None)
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    Ok(())
}

/// The jobs' side of the server.
fn jobs(w: &OnCallWorld) -> ExecutorDeps {
    ExecutorDeps::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        Arc::new(LocalCacheBackend::new(100)),
    )
}

/// The entries of the incident's feed that are not about its policies, without their links, and
/// who each says did it.
async fn feed_of_incident(
    w: &OnCallWorld,
    incident: Uuid,
) -> TestResult<Vec<(String, Option<Uuid>)>> {
    let entries: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "userId" FROM "IncidentFeed"
           WHERE "incidentId" = $1
             AND "incidentFeedEventType" NOT IN ('OnCallPolicy', 'OnCallNotification')
           ORDER BY "postedAt", "createdAt""#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    Ok(entries
        .into_iter()
        .map(|(entry, by)| (without_links(&entry), by))
        .collect())
}

/// The page of each person about the record, and who answered it.
async fn answered(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<Vec<(String, Option<String>)>> {
    let pages = w.pages(kind, record).await?.into_iter();
    Ok(pages
        .map(
            |Page {
                 person,
                 answered_by,
                 ..
             }| (person, answered_by),
        )
        .collect())
}

fn by_ada() -> Vec<(String, Option<String>)> {
    vec![("Ada".to_string(), Some("Ada".to_string()))]
}

/// The project promises an answer within ten minutes.
async fn promise_an_answer(w: &OnCallWorld) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule" ("version", "projectId", "name", "order", "isEnabled",
               "responseTimeInMinutes", "resolutionTimeInMinutes")
           VALUES (1, $1, 'Ten minutes', 1, true, 10, 600)"#,
    )
    .bind(PROJECT)
    .execute(&w.pool)
    .await?;
    Ok(())
}

/// What became of the promise once its ten minutes are over, and whether somebody answered.
async fn promise_after_its_deadline(w: &OnCallWorld, incident: Uuid) -> TestResult<(String, bool)> {
    sqlx::query(
        r#"UPDATE "IncidentSla" SET "slaStartedAt" = now() - interval '20 minutes',
               "responseDeadline" = now() - interval '10 minutes' WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .execute(&w.pool)
    .await?;
    check_sla_breaches(&jobs(w), &JobDeadline::none()).await?;
    Ok(sqlx::query_as(
        r#"SELECT "status", "respondedAt" IS NOT NULL FROM "IncidentSla" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_one(&w.pool)
    .await?)
}

/// An incident with a linked alert, alone in an episode, each with a policy of its own that goes
/// on to Dan. Ada answers her page about the incident, in each of the places in turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_that_follows_an_acknowledgement_follows_the_answer_to_a_page() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    promise_an_answer(&w).await?;
    let checkout = w.policy("Checkout", &[(&[ADA], 5), (&[DAN], 5)]).await?;
    let alerts = w.policy("Alerts", &[(&[FAY], 5), (&[DAN], 5)]).await?;
    let episodes = w.policy("Episodes", &[(&[CAT], 5), (&[DAN], 5)]).await?;
    for way in Way::ALL {
        let incident = w
            .open(Kind::Incident, Severity::Critical, &[checkout])
            .await?;
        let alert = w.open(Kind::Alert, Severity::Critical, &[alerts]).await?;
        w.create_row(
            "IncidentAlert",
            json!({ "projectId": PROJECT, "incidentId": incident, "alertId": alert }),
        )
        .await?;
        let episode = w
            .open_episode_of(Kind::Incident, &[incident], &[episodes])
            .await?;
        let paged = [
            (Kind::Incident, incident, "Ada"),
            (Kind::Alert, alert, "Fay"),
            (Kind::IncidentEpisode, episode, "Cat"),
        ];
        for (kind, record, person) in paged {
            assert_eq!(w.wait_for_people(kind, record, 1).await?, [person]);
        }
        w.settle().await;
        w.measured.take();

        answer(&w, way, Kind::Incident, incident, ADA).await?;
        w.settle().await;

        // Ada's page is answered, and the incident acknowledged by her, once.
        assert_eq!(
            answered(&w, Kind::Incident, incident).await?,
            by_ada(),
            "{way:?}"
        );
        let acknowledged = w
            .moved_by(Kind::Incident, incident, State::Acknowledged)
            .await?;
        assert_eq!(acknowledged, [Some(ADA)], "{way:?}");
        // The alert came along.
        assert_eq!(
            w.state_of(Kind::Alert, alert).await?,
            Some(Kind::Alert.state(State::Acknowledged)),
            "{way:?}"
        );
        // Ada leads the incident.
        let roles: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "userId", "incidentRoleId" FROM "IncidentMember"
               WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(incident)
        .fetch_all(&w.pool)
        .await?;
        assert_eq!(roles, [(ADA, COMMANDER)], "{way:?}");
        // The feed says all of it, once.
        let told = feed_of_incident(&w, incident).await?;
        for (news, by) in [
            ("State** to **Acknowledged**", Some(Some(ADA))),
            ("**Ada Lovelace** became the **Incident Commander**", None),
            ("**1 linked alert** moved to **Acknowledged**", None),
        ] {
            let said: Vec<Option<Uuid>> = told
                .iter()
                .filter(|(entry, _)| entry.contains(news))
                .map(|(_, by)| *by)
                .collect();
            assert_eq!(said.len(), 1, "{way:?}: {news} in {told:#?}");
            assert!(by.is_none_or(|by| said == [by]), "{way:?}: {told:#?}");
        }
        // How long it took is measured, for both.
        let measured = w.measured.take();
        assert!(measured.contains(&incident), "{way:?}");
        assert!(measured.contains(&alert), "{way:?}");
        // The promise is kept.
        assert_eq!(
            promise_after_its_deadline(&w, incident).await?,
            ("On Track".to_string(), true),
            "{way:?}"
        );
        // The episode is acknowledged, and nobody is paged any more.
        assert_eq!(
            w.state_of(Kind::IncidentEpisode, episode).await?,
            Some(Kind::IncidentEpisode.state(State::Acknowledged)),
            "{way:?}"
        );
        w.run_job(6).await?;
        for (kind, record, person) in paged {
            assert_eq!(
                w.people_notified(kind, record).await?,
                [person],
                "{way:?} {kind:?}"
            );
        }
    }

    // Nobody answers this one.
    let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    assert_eq!(
        promise_after_its_deadline(&w, incident).await?,
        ("Response Breached".to_string(), false)
    );
    Ok(())
}

/// The same for the other kinds of record: what is acknowledged is acknowledged by whoever
/// answered, and an episode follows its only alert.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_kind_of_record_is_acknowledged_by_whoever_answers_its_page() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let checkout = w.policy("Checkout", &[(&[ADA], 5), (&[DAN], 5)]).await?;
    let episodes = w.policy("Episodes", &[(&[CAT], 5), (&[DAN], 5)]).await?;
    for way in Way::ALL {
        for kind in [Kind::Alert, Kind::IncidentEpisode, Kind::AlertEpisode] {
            let record = w.open(kind, Severity::Critical, &[checkout]).await?;
            let episode = if kind == Kind::Alert {
                Some(w.open_episode_of(kind, &[record], &[episodes]).await?)
            } else {
                None
            };
            w.wait_for_people(kind, record, 1).await?;
            if let Some(episode) = episode {
                w.wait_for_people(Kind::AlertEpisode, episode, 1).await?;
            }
            w.settle().await;

            answer(&w, way, kind, record, ADA).await?;
            w.settle().await;

            assert_eq!(
                answered(&w, kind, record).await?,
                by_ada(),
                "{way:?} {kind:?}"
            );
            assert_eq!(
                w.moved_by(kind, record, State::Acknowledged).await?,
                [Some(ADA)],
                "{way:?} {kind:?}"
            );
            w.run_job(6).await?;
            assert_eq!(
                w.people_notified(kind, record).await?,
                ["Ada"],
                "{way:?} {kind:?}"
            );
            if let Some(episode) = episode {
                assert_eq!(
                    w.state_of(Kind::AlertEpisode, episode).await?,
                    Some(Kind::AlertEpisode.state(State::Acknowledged)),
                    "{way:?}"
                );
                assert_eq!(
                    w.people_notified(Kind::AlertEpisode, episode).await?,
                    ["Cat"],
                    "{way:?}"
                );
            }
        }
    }
    Ok(())
}

/// Dan started the policy by hand, so Cat acknowledging the record first does not end Ada's page.
/// Ada's own answer ends it, wherever she gives it, and leaves the record as Cat left it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_is_answered_though_a_colleague_was_quicker_with_the_record() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    for way in Way::ALL {
        for kind in Kind::ALL {
            let record = w.open(kind, Severity::Critical, &[]).await?;
            w.start_policy(kind, record, policy, &signed_in(DAN))
                .await?;
            w.wait_for_people(kind, record, 1).await?;
            w.settle().await;
            w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
                .await?;
            assert_eq!(
                answered(&w, kind, record).await?,
                [("Ada".to_string(), None)],
                "{way:?} {kind:?}"
            );

            answer_expecting(
                &w,
                way,
                kind,
                record,
                ADA,
                CustomChannelActionResult::AlreadyAcknowledged,
            )
            .await?;
            w.run_job(6).await?;

            assert_eq!(
                answered(&w, kind, record).await?,
                by_ada(),
                "{way:?} {kind:?}"
            );
            assert_eq!(
                w.people_notified(kind, record).await?,
                ["Ada"],
                "{way:?} {kind:?}"
            );
            assert_eq!(
                w.moved_by(kind, record, State::Acknowledged).await?,
                [Some(CAT)],
                "{way:?} {kind:?}"
            );
        }
    }
    Ok(())
}

/// Cat resolves the record while Ada's phone still rings. Her 1 is her answer all the same, and
/// does not open the record again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_pressed_after_the_record_was_resolved_leaves_it_resolved() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 5)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        w.move_to(kind, record, State::Resolved, &signed_in(CAT))
            .await?;

        answer(&w, Way::Keypad, kind, record, ADA).await?;

        assert_eq!(answered(&w, kind, record).await?, by_ada(), "{kind:?}");
        assert_eq!(
            w.state_of(kind, record).await?,
            Some(kind.state(State::Resolved)),
            "{kind:?}"
        );
        let acknowledged = w.moved_by(kind, record, State::Acknowledged).await?;
        assert_eq!(acknowledged, [], "{kind:?}");
    }
    Ok(())
}

/// Two policies page Ada about the same record: she hears of it once, and her one answer is the
/// answer to both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_answer_is_the_answer_to_every_policy_that_paged_for_the_record() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let checkout = w.policy("Checkout", &[(&[ADA], 5)]).await?;
    let database = w.policy("Database", &[(&[ADA], 5)]).await?;
    for way in Way::ALL {
        let record = w
            .open(Kind::Incident, Severity::Critical, &[checkout, database])
            .await?;
        w.wait_for_people(Kind::Incident, record, 1).await?;
        w.settle().await;
        assert_eq!(w.people_notified(Kind::Incident, record).await?, ["Ada"]);

        answer(&w, way, Kind::Incident, record, ADA).await?;

        let acknowledged: Vec<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "status", "acknowledgedByUserId" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(record)
        .fetch_all(&w.pool)
        .await?;
        // In a chat she acknowledges the incident itself, which ends its runs for everybody.
        let is_in_chat = matches!(way, Way::Slack | Way::Teams);
        let by = (!is_in_chat).then_some(ADA);
        let over = ("Execution Completed".to_string(), by);
        assert_eq!(acknowledged, [over.clone(), over], "{way:?}");
        let pages = [by_ada(), by_ada()].concat();
        assert_eq!(
            answered(&w, Kind::Incident, record).await?,
            pages,
            "{way:?}"
        );
    }
    Ok(())
}

/// Acknowledge pressed in a chat on a record that a colleague resolved answers nobody's page: the
/// record's end did. And a press on a record nobody acknowledged is an acknowledgement, not a
/// late one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_press_in_a_chat_answers_only_the_pages_of_whoever_pressed() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Checkout", &[(&[ADA, BOB], 60)]).await?;
    for way in [Way::Slack, Way::Teams] {
        let record = w.open(Kind::Incident, Severity::Critical, &[]).await?;
        for _ in 0..2 {
            // A run ends for everybody with one answer: Ada's and Bob's are runs of their own.
            w.start_policy(Kind::Incident, record, policy, &signed_in(DAN))
                .await?;
        }
        w.wait_for_people(Kind::Incident, record, 2).await?;
        w.settle().await;
        w.move_to(
            Kind::Incident,
            record,
            State::Acknowledged,
            &InteractionProps::root(),
        )
        .await?;
        // Fay was paged by nobody.
        answer_in_chat(&w, way, record, FAY).await?;
        let open = answered(&w, Kind::Incident, record).await?;
        assert!(open.iter().all(|(_, by)| by.is_none()), "{way:?} {open:?}");

        w.move_to(Kind::Incident, record, State::Resolved, &signed_in(CAT))
            .await?;
        answer_in_chat(&w, way, record, ADA).await?;
        let over = answered(&w, Kind::Incident, record).await?;
        assert!(over.iter().all(|(_, by)| by.is_none()), "{way:?} {over:?}");
    }
    Ok(())
}

async fn answer_in_chat(w: &OnCallWorld, way: Way, record: Uuid, person: Uuid) -> TestResult {
    let action = acknowledge_action(Kind::Incident);
    if way == Way::Slack {
        press_in_slack(w, person, action, record).await
    } else {
        press_in_teams(w, person, action, record).await
    }
}

/// While Incidents is switched off on the server, Acknowledge pressed in a chat acknowledges
/// nothing, neither the incident nor the page of whoever pressed. It holds for the press itself,
/// which for somebody who had to connect their account first is carried out later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_answers_no_page_while_its_product_is_switched_off() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 60)]).await?;
    let record = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    w.start_policy(Kind::Incident, record, policy, &signed_in(DAN))
        .await?;
    w.wait_for_people(Kind::Incident, record, 1).await?;
    w.settle().await;

    let products = ServerProducts::new(Arc::clone(&w.service), "monitors", false);
    let service = (*w.service).clone().with_server_products(products);
    let moves = RecordMoves {
        pool: &w.pool,
        service: &service,
        answers: &answers(&w),
        base_url: None,
    };
    let member = ChatMember {
        project_id: PROJECT,
        user_id: ADA,
        props: signed_in(ADA),
    };
    let button = RecordMove::of_action("AcknowledgeIncident").ok_or("no such button")?;
    // In time, and after Cat was quicker.
    for quicker in [None, Some(CAT)] {
        if let Some(cat) = quicker {
            let cat = signed_in(cat);
            w.move_to(Kind::Incident, record, State::Acknowledged, &cat)
                .await?;
        }
        let pressed = moves.run(&member, &button, record, None).await;
        let off = "Incidents is switched off on this server. A server admin can switch";
        assert!(
            matches!(&pressed, Err(ChatRefusal::Said(why)) if why.starts_with(off)),
            "{pressed:?}"
        );
        let pages = answered(&w, Kind::Incident, record).await?;
        assert_eq!(pages, [("Ada".to_string(), None)]);
        let acknowledged = w.moved_by(Kind::Incident, record, State::Acknowledged);
        assert_eq!(acknowledged.await?, Vec::from_iter(quicker.map(Some)));
    }
    Ok(())
}

/// The link of a page is signed with the key the server checks it with: its `ENCRYPTION_SECRET`,
/// or, while that is one OneUptime ships, the key that the installation made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_link_of_a_page_is_signed_with_the_key_it_is_checked_with() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w.pool,
        format!(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{ADA}'"#),
    )
    .await?;
    w.notify(ADA, 5).await?;
    let (shipped, own) = ("please-change-this-to-random-value", "the operator's own");
    for secret in [shipped, own] {
        let policy = w.policy(secret, &[(&[ADA], 30)]).await?;
        let incident = open(&w, Kind::Incident, policy).await?;
        let five_minutes_on = format!(
            r#"UPDATE "UserOnCallLog" SET "createdAt" = now() - interval '5 minutes'
               WHERE "triggeredByIncidentId" = '{incident}'"#
        );
        run_sql(&w.pool, five_minutes_on).await?;
        let settings = EnvSource::from_pairs([("ENCRYPTION_SECRET", secret)]);
        worker_sends_what_is_due(&w.workers().with_env(settings)).await?;
        on_their_way::finish().await;

        let notification = w.notification_of(Kind::Incident, incident, ADA).await?;
        let notification = notification.to_string();
        let page = format!("/acknowledge-page/{notification}?{PAGE_LINK_TOKEN_PARAM}&#x3D;");
        let letters = w.letters_to("ada");
        let link = letters.iter().find_map(|letter| letter.split_once(&page));
        let (_, token) = link.ok_or("no letter has the link")?;
        let (token, _) = token.split_once('"').ok_or("the link has no end")?;
        let made: String =
            sqlx::query_scalar(r#"SELECT "signingKey" FROM "InstanceTokenSigningKey""#)
                .fetch_one(&w.pool)
                .await?;
        let key = if secret == shipped { &made } else { secret };
        assert!(
            is_valid_page_link_token(Some(token), &notification, Some(key), Utc::now()),
            "{secret}"
        );
    }
    Ok(())
}

//! The pages behind the links of a page (#17068): whoever a text message woke up is not signed
//! in, and has only them to go by. They tell what the record is about and where it stands, also
//! once their button was pressed, and who ended the page before it was pressed, and when.

use crate::on_call_world::{
    api_key, policies_json, run_sql, signed_in, Kind, OnCallWorld, Severity, State, TestResult,
    ADA, BOB, DAN, PROJECT, SECRET,
};
use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_db_pg::InteractionProps;
use ou_domain_incidents::build_router;
use ou_domain_incidents::link_pages::{
    ACKNOWLEDGE_LINK_REFUSED, OBSERVER_LINK_REFUSED, PASS_ON_LINK_REFUSED,
};
use ou_domain_incidents::page_links::{sign_page_link_token, PAGE_LINK_TOKEN_PARAM};
use serde_json::json;
use tower::ServiceExt as _;
use uuid::Uuid;

/// What a browser says it can show.
const BROWSER: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
/// The day everything happened, on Ada's clock in New York.
const THAT_MORNING: &str = "Jan 15, 2026, 4:30 AM EST";

/// What a link or its button is answered with.
async fn answer(w: &OnCallWorld, request: Request<Body>) -> TestResult<(StatusCode, String)> {
    let answer = build_router(w.state()).oneshot(request).await?;
    let status = answer.status();
    let html = to_bytes(answer.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(html.to_vec())?))
}

/// The texts of a page, from top to bottom.
fn texts_of(html: &str) -> Vec<String> {
    let card = html.split_once(r#"<div class="card">"#);
    let texts = card.map_or(html, |(_, card)| card).split('<');
    texts
        .filter_map(|part| part.split_once('>'))
        .map(|(_, text)| text.trim().replace('\u{a0}', " "))
        .filter(|text| !text.is_empty() && text != "&#10003;")
        .collect()
}

/// What a link or its button is answered with: the texts of the page, from top to bottom.
async fn read(w: &OnCallWorld, request: Request<Body>) -> TestResult<(StatusCode, Vec<String>)> {
    let (status, html) = answer(w, request).await?;
    Ok((status, texts_of(&html)))
}

/// The links of Ada's first notification about a record.
struct Links {
    notification: String,
    token: String,
}

impl Links {
    async fn of(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Self> {
        let notification = w.notification_of(kind, record, ADA).await?.to_string();
        let token = sign_page_link_token(SECRET, &notification, Utc::now()).ok_or("no token")?;
        Ok(Self {
            notification,
            token,
        })
    }

    /// The page that the link opens: `acknowledge-page` or `pass-on-page`.
    async fn open(&self, w: &OnCallWorld, page: &str) -> TestResult<Vec<String>> {
        let (notification, token) = (&self.notification, &self.token);
        let request = Request::get(format!(
            "/user-notification-log-timeline/{page}/{notification}?{PAGE_LINK_TOKEN_PARAM}={token}"
        ));
        let (status, texts) = read(w, request.body(Body::empty())?).await?;
        assert_eq!(status, StatusCode::OK, "{page}: {texts:?}");
        Ok(texts)
    }

    /// The page that pressing the button of one of them answers with: `acknowledge` or `pass-on`.
    async fn press(&self, w: &OnCallWorld, button: &str) -> TestResult<Vec<String>> {
        let path = format!("{button}/{}", self.notification);
        let (status, texts) = read(w, pressed(&path, &self.token, Some(BROWSER))?).await?;
        assert_eq!(status, StatusCode::OK, "{button}: {texts:?}");
        Ok(texts)
    }

    /// Opens and presses all of them without a token, with one that is over and with another
    /// message's: each answers why (`refused`, or that it cannot escalate), names the kind of
    /// `record`, and opens it in the Dashboard. Nothing else is in the page, nor in its tab.
    async fn say_only_the_kind(
        &self,
        w: &OnCallWorld,
        kind: Kind,
        record: Uuid,
        refused: &str,
    ) -> TestResult {
        let (name, path) = match kind {
            Kind::Incident => ("Incident", "incidents"),
            Kind::Alert => ("Alert", "alerts"),
            Kind::IncidentEpisode => ("Incident Episode", "incidents/episodes"),
            Kind::AlertEpisode => ("Alert Episode", "alerts/episodes"),
        };
        let noun = name.to_lowercase();
        let of_kind = format!(
            "This link was for an {noun}. You can open the {noun} in OneUptime when you are signed in."
        );
        let opens = format!(r#"/dashboard/{PROJECT}/{path}/{record}" data-testid="view-details""#);
        let (notification, now) = (&self.notification, Utc::now());
        let signed = |page: &str, at| sign_page_link_token(SECRET, page, at).ok_or("no token");
        let over = signed(notification, now - Duration::days(8))?;
        let another = signed(&Uuid::new_v4().to_string(), now)?;
        for token in [None, Some(over), Some(another)] {
            let query = token
                .as_ref()
                .map(|token| format!("?{PAGE_LINK_TOKEN_PARAM}={token}"));
            let query = query.unwrap_or_default();
            let mut asked = Vec::new();
            for page in ["acknowledge-page", "acknowledge", "pass-on-page"] {
                let link = format!("/user-notification-log-timeline/{page}/{notification}{query}");
                let request = Request::get(link).body(Body::empty())?;
                asked.push((page, StatusCode::OK, request));
            }
            for button in ["acknowledge", "pass-on"] {
                let path = format!("{button}/{notification}");
                let token = token.as_deref().unwrap_or_default();
                let request = pressed(&path, token, Some(BROWSER))?;
                asked.push((button, StatusCode::FORBIDDEN, request));
            }
            for (link, status, request) in asked {
                let (answered, html) = answer(w, request).await?;
                assert_eq!(answered, status, "{link}: {html}");
                let why = if link.starts_with("pass-on") {
                    PASS_ON_LINK_REFUSED
                } else {
                    refused
                };
                assert_eq!(
                    texts_of(&html),
                    [
                        "This link has expired".to_string(),
                        format!("{why} {of_kind}"),
                        format!("View {name}"),
                    ],
                    "{link}"
                );
                assert!(
                    html.contains("<title>This link has expired</title>"),
                    "{html}"
                );
                assert!(html.contains(&opens), "{link}: {html}");
                for told in ["Checkout", "Nobody can pay", "Critical", "Dan Rather"] {
                    assert!(!html.contains(told), "{link}, {told}: {html}");
                }
            }
        }
        Ok(())
    }
}

/// The form of a page, as its button sends it.
fn pressed(path: &str, token: &str, accept: Option<&str>) -> TestResult<Request<Body>> {
    let mut request = Request::post(format!("/user-notification-log-timeline/{path}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(accept) = accept {
        request = request.header(header::ACCEPT, accept);
    }
    Ok(request.body(Body::from(format!("{PAGE_LINK_TOKEN_PARAM}={token}")))?)
}

/// Whether a page tells `lines`, one after the other.
fn tells(page: &[String], lines: &[&str]) -> bool {
    page.windows(lines.len()).any(|shown| shown == lines)
}

/// The record as the pages name it: "Incident #1".
async fn label(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<String> {
    let (noun, column) = match kind {
        Kind::Incident => ("Incident", "incidentNumber"),
        Kind::Alert => ("Alert", "alertNumber"),
        Kind::IncidentEpisode => ("Incident Episode", "episodeNumber"),
        Kind::AlertEpisode => ("Alert Episode", "episodeNumber"),
    };
    let number: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("{column}WithPrefix", '#' || "{column}") FROM "{}" WHERE "_id" = $1"#,
        kind.table()
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?;
    Ok(format!("{noun} {number}"))
}

/// Ada reads times on the clock of New York.
async fn in_new_york(w: &OnCallWorld) -> TestResult {
    let sql = format!(r#"UPDATE "User" SET "timezone" = 'America/New_York' WHERE "_id" = '{ADA}'"#);
    run_sql(&w.pool, sql).await
}

/// Has the record moved to where it is now [`THAT_MORNING`].
async fn moved_that_morning(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    let (table, record_column, state_column) = kind.state_timeline();
    let created = kind.state(State::Created);
    let sql = format!(
        r#"UPDATE "{table}" SET "startsAt" = CASE WHEN "{state_column}" = '{created}'
               THEN timestamptz '2026-01-15T09:00:00Z' ELSE timestamptz '2026-01-15T09:30:00Z' END
           WHERE "{record_column}" = '{record}'"#
    );
    run_sql(&w.pool, sql).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pages_behind_a_link_tell_what_is_known_of_the_record() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    in_new_york(&w).await?;
    let policy = w.policy("Primary", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    let checkout = w.monitor().await?;
    let login = Uuid::new_v4();
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               SELECT '{login}', 1, '{PROJECT}', 'Login page', 'login-page', 'Website', "_id" FROM "MonitorStatus";"#
        ),
    )
    .await?;
    let on = |kind: Kind| {
        json!({
            "projectId": PROJECT,
            "title": "Checkout down",
            "description": "Nobody can pay.\nSince the last release.",
            kind.severity_column(): kind.severity(Severity::Critical),
            "onCallDutyPolicies": policies_json(&[policy]),
        })
    };
    let mut incident = on(Kind::Incident);
    incident["monitors"] = json!([{ "_id": checkout }, { "_id": login }]);
    let mut alert = on(Kind::Alert);
    alert["monitorId"] = json!(checkout);

    let mut records = Vec::new();
    for (kind, record) in [(Kind::Incident, incident), (Kind::Alert, alert)] {
        let record = w.create_row(kind.table(), record).await?;
        let episode = w.open_episode_of(kind, &[record], &[policy]).await?;
        records.extend([(kind, record), (kind.episode(), episode)]);
    }
    for (kind, record) in records {
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let (since, last) = match kind {
            Kind::Incident => ("declaredAt", None),
            Kind::Alert => ("createdAt", None),
            Kind::IncidentEpisode => ("declaredAt", Some("lastIncidentAddedAt")),
            Kind::AlertEpisode => ("createdAt", Some("lastAlertAddedAt")),
        };
        let last = last.map(|last| format!(r#", "{last}" = '2026-10-17T03:28:00Z'"#));
        let sql = format!(
            r#"UPDATE "{}" SET "{since}" = '2026-01-15T09:30:00Z'{} WHERE "_id" = '{record}'"#,
            kind.table(),
            last.unwrap_or_default(),
        );
        run_sql(&w.pool, sql).await?;

        let mut lines = vec!["Severity", "Critical", "Current State", "Created"];
        lines.extend(["Project", "Acme"]);
        lines.extend(match kind {
            Kind::Incident => vec![
                "Monitors",
                "Checkout API, Login page",
                "Declared At",
                THAT_MORNING,
            ],
            Kind::Alert => vec!["Monitor", "Checkout API", "Raised At", THAT_MORNING],
            Kind::IncidentEpisode => vec![
                "Incidents In Episode",
                "1",
                "Declared At",
                THAT_MORNING,
                "Last Incident At",
                "Oct 16, 2026, 11:28 PM EDT",
            ],
            Kind::AlertEpisode => vec![
                "Alerts In Episode",
                "1",
                "Started At",
                THAT_MORNING,
                "Last Alert At",
                "Oct 16, 2026, 11:28 PM EDT",
            ],
        });
        let links = Links::of(&w, kind, record).await?;
        for page in ["acknowledge-page", "pass-on-page"] {
            let page = links.open(&w, page).await?;
            assert!(tells(&page, &lines), "{kind:?}: {page:#?}");
            let described = ["Checkout down", "Nobody can pay.\nSince the last release."];
            let is_described = matches!(kind, Kind::Incident | Kind::Alert);
            assert_eq!(
                tells(&page, &described),
                is_described,
                "{kind:?}: {page:#?}"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn once_acknowledged_the_page_shows_the_new_state() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Primary", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let links = Links::of(&w, kind, record).await?;
        let page = links.open(&w, "acknowledge-page").await?;
        assert!(tells(&page, &["Current State", "Created"]), "{page:#?}");

        let page = links.press(&w, "acknowledge").await?;
        let done = format!("You acknowledged {}.", label(&w, kind, record).await?);
        assert_eq!(page[..2], ["Acknowledged - Checkout down", &done]);
        assert!(
            tells(&page, &["Current State", "Acknowledged"]),
            "{page:#?}"
        );
        w.settle().await;
    }
    Ok(())
}

/// A record whose switches were never set is a record like any other, and no private one: its page
/// opens and answers, and who was told of it can be read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_with_unset_switches_has_its_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Primary", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let unset = match kind {
            Kind::Incident => r#""isPrivate" = NULL, "isVisibleOnStatusPage" = NULL"#,
            _ => r#""isPrivate" = NULL"#,
        };
        let table = kind.table();
        let sql = format!(r#"UPDATE "{table}" SET {unset} WHERE "_id" = '{record}'"#);
        run_sql(&w.pool, sql).await?;

        let links = Links::of(&w, kind, record).await?;
        let page = links.open(&w, "acknowledge-page").await?;
        assert!(tells(&page, &["Current State", "Created"]), "{page:#?}");
        let page = links.press(&w, "acknowledge").await?;
        assert_eq!(page[0], "Acknowledged - Checkout down", "{page:#?}");
        w.settle().await;

        if matches!(kind, Kind::Incident | Kind::Alert) {
            let path = format!("/who-was-told/{}/{record}", kind.slug());
            let told = w.request(ADA, Method::GET, &path).await?;
            assert_eq!(told["people"][0]["name"], "Ada Lovelace", "{told}");
        }
    }
    Ok(())
}

/// How a page ended before Ada pressed a button of hers.
#[derive(Debug, Clone, Copy)]
enum Before {
    /// Bob, whom her level pages too, acknowledged it by the link of his email.
    BobByLink,
    /// Dan, whom nobody paged, acknowledged the record in the Dashboard.
    DanInTheDashboard,
    /// Dan resolved it there.
    DanResolvedIt,
    /// A script acknowledged it.
    Script,
    /// A script resolved it.
    ScriptResolvedIt,
    /// She acknowledged it in the Dashboard herself.
    Herself,
}

impl Before {
    const ALL: [Self; 6] = [
        Self::BobByLink,
        Self::DanInTheDashboard,
        Self::DanResolvedIt,
        Self::Script,
        Self::ScriptResolvedIt,
        Self::Herself,
    ];

    async fn happen(self, w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
        let (state, props): (State, InteractionProps) = match self {
            Self::BobByLink => {
                let notification = w.notification_of(kind, record, BOB).await?.to_string();
                let token = sign_page_link_token(SECRET, &notification, Utc::now());
                let path = format!("acknowledge/{notification}");
                let press = pressed(&path, &token.ok_or("no token")?, Some(BROWSER))?;
                let (status, page) = read(w, press).await?;
                assert_eq!(status, StatusCode::OK, "{page:?}");
                return Ok(());
            }
            Self::DanInTheDashboard => (State::Acknowledged, signed_in(DAN)),
            Self::DanResolvedIt => (State::Resolved, signed_in(DAN)),
            Self::Script => (State::Acknowledged, api_key()),
            Self::ScriptResolvedIt => (State::Resolved, api_key()),
            Self::Herself => (State::Acknowledged, signed_in(ADA)),
        };
        w.move_to(kind, record, state, &props).await
    }

    /// The heading of the pages, and what they say of the record that is called `label`.
    fn told(self, label: &str) -> (&'static str, String) {
        let acknowledged = "Already acknowledged - Checkout down";
        let resolved = "Already resolved - Checkout down";
        let on = format!("on {THAT_MORNING}");
        match self {
            Self::BobByLink => (
                acknowledged,
                format!("{label} was already acknowledged by Bob Kahn {on}"),
            ),
            Self::DanInTheDashboard => (
                acknowledged,
                format!("{label} was already acknowledged by Dan Rather {on}"),
            ),
            Self::DanResolvedIt => (
                resolved,
                format!("{label} was already resolved by Dan Rather {on}"),
            ),
            Self::Script => (
                acknowledged,
                format!("{label} was already acknowledged {on}"),
            ),
            Self::ScriptResolvedIt => (resolved, format!("{label} was already resolved {on}")),
            Self::Herself => (
                acknowledged,
                format!("You already acknowledged {label} {on}"),
            ),
        }
    }
}

/// A page that is over says who ended it, and when, on the reader's clock and with the day: on
/// both of its pages, and to a button that was pressed too late.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_is_over_names_who_ended_it_and_when() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    in_new_york(&w).await?;
    let policy = w
        .policy("Primary", &[(&[ADA, BOB], 30), (&[DAN], 30)])
        .await?;
    for (before, kind) in Before::ALL.into_iter().zip(Kind::ALL.into_iter().cycle()) {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        let links = Links::of(&w, kind, record).await?;
        before.happen(&w, kind, record).await?;
        w.settle().await;
        moved_that_morning(&w, kind, record).await?;

        let (heading, said) = before.told(&label(&w, kind, record).await?);
        let whole = format!("{said}.");
        let nothing_to_escalate = format!("{said}, so there is nothing to escalate.");
        let page = links.open(&w, "acknowledge-page").await?;
        assert_eq!(page[..2], [heading, &whole], "{before:?}, {kind:?}");
        let page = links.press(&w, "acknowledge").await?;
        assert_eq!(page[..2], [heading, &whole], "{before:?}, {kind:?}");
        let page = links.open(&w, "pass-on-page").await?;
        assert_eq!(
            page[..2],
            [heading, &nothing_to_escalate],
            "{before:?}, {kind:?}"
        );
        let page = links.press(&w, "pass-on").await?;
        assert_eq!(
            page[..2],
            [heading, &nothing_to_escalate],
            "{before:?}, {kind:?}"
        );
    }
    Ok(())
}

/// Whoever chose a clock reads every time of these pages on it, as in their emails. Without a
/// choice it is the 12-hour one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_time_is_on_the_clock_its_reader_chose() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    in_new_york(&w).await?;
    let policy = w.policy("Primary", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    let kind = Kind::AlertEpisode;
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    w.wait_for_people(kind, record, 1).await?;
    w.settle().await;
    w.move_to(kind, record, State::Acknowledged, &signed_in(DAN))
        .await?;
    w.settle().await;
    moved_that_morning(&w, kind, record).await?;
    let sql = format!(
        r#"UPDATE "AlertEpisode" SET "createdAt" = '2026-01-15T09:30:00Z',
               "lastAlertAddedAt" = '2026-10-17T03:28:00Z' WHERE "_id" = '{record}'"#
    );
    run_sql(&w.pool, sql).await?;

    let links = Links::of(&w, kind, record).await?;
    let label = label(&w, kind, record).await?;
    for (clock, morning, night) in [
        (
            "'24-hour'",
            "Jan 15, 2026, 04:30 EST",
            "Oct 16, 2026, 23:28 EDT",
        ),
        ("'12-hour'", THAT_MORNING, "Oct 16, 2026, 11:28 PM EDT"),
        ("NULL", THAT_MORNING, "Oct 16, 2026, 11:28 PM EDT"),
    ] {
        let sql = format!(r#"UPDATE "User" SET "clockFormat" = {clock} WHERE "_id" = '{ADA}'"#);
        run_sql(&w.pool, sql).await?;
        for page in ["acknowledge-page", "pass-on-page"] {
            let page = links.open(&w, page).await?;
            let ended = format!("{label} was already acknowledged by Dan Rather on {morning}");
            assert!(page[1].starts_with(&ended), "{clock}: {page:#?}");
            let times = ["Started At", morning, "Last Alert At", night];
            assert!(tells(&page, &times), "{clock}: {page:#?}");
        }
    }
    Ok(())
}

/// Whoever left the project since is named all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_acknowledged_and_left_the_project_is_named() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Primary", &[(&[ADA], 30)]).await?;
    let kind = Kind::Incident;
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    w.wait_for_people(kind, record, 1).await?;
    w.settle().await;
    w.move_to(kind, record, State::Acknowledged, &signed_in(DAN))
        .await?;
    w.leave_project(DAN).await?;
    moved_that_morning(&w, kind, record).await?;

    let page = Links::of(&w, kind, record)
        .await?
        .open(&w, "acknowledge-page")
        .await?;
    // She chose no time zone.
    let said = format!(
        "{} was already acknowledged by Dan Rather on Jan 15, 2026, 9:30 AM UTC.",
        label(&w, kind, record).await?
    );
    assert_eq!(page[1], said);
    Ok(())
}

/// Somebody who is only kept informed acknowledges nothing, and is not told that they did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_observer_reads_that_they_have_seen_the_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    in_new_york(&w).await?;
    let policy = w.policy("Management", &[(&[ADA], 30)]).await?;
    let kind = Kind::Incident;
    let severity = Severity::Critical;
    let rule = w
        .on_call_rule(kind, "Keep informed", "Right Away", severity, &[policy])
        .await?;
    let sql =
        format!(r#"UPDATE "IncidentOnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{rule}'"#);
    run_sql(&w.pool, sql).await?;
    let record = w.open(kind, severity, &[]).await?;
    w.wait_for_people(kind, record, 1).await?;
    w.settle().await;
    let links = Links::of(&w, kind, record).await?;
    let label = label(&w, kind, record).await?;

    links
        .say_only_the_kind(&w, kind, record, OBSERVER_LINK_REFUSED)
        .await?;
    let page = links.press(&w, "acknowledge").await?;
    let seen = format!("You marked {label} as seen. The incident is not acknowledged by this.");
    assert_eq!(page[..2], ["Marked as seen - Checkout down", &seen]);
    assert!(tells(&page, &["Current State", "Created"]), "{page:#?}");

    let sql = r#"UPDATE "UserOnCallLog" SET "acknowledgedAt" = '2026-01-15T09:30:00Z'"#;
    run_sql(&w.pool, sql.to_string()).await?;
    let already = format!("You already marked this page as seen on {THAT_MORNING}.");
    let page = links.open(&w, "acknowledge-page").await?;
    assert_eq!(
        page[..2],
        ["Already marked as seen - Checkout down", &already]
    );
    let page = links.press(&w, "acknowledge").await?;
    assert_eq!(
        page[..2],
        ["Already marked as seen - Checkout down", &already]
    );
    links
        .say_only_the_kind(&w, kind, record, OBSERVER_LINK_REFUSED)
        .await
}

/// Whoever presses the button of a page in a browser reads a page, also when their link is not
/// good for it. A program reads the error, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_button_whose_link_is_refused_answers_a_browser_with_a_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Primary", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    let kind = Kind::Incident;
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    w.wait_for_people(kind, record, 1).await?;
    w.settle().await;
    let page = w.notification_of(kind, record, ADA).await?.to_string();
    let nobodys = Uuid::new_v4().to_string();

    for (button, refused) in [
        ("acknowledge", ACKNOWLEDGE_LINK_REFUSED),
        ("pass-on", PASS_ON_LINK_REFUSED),
    ] {
        for (id, status, heading) in [
            (
                page.as_str(),
                StatusCode::FORBIDDEN,
                "This link has expired",
            ),
            (
                nobodys.as_str(),
                StatusCode::NOT_FOUND,
                "This page is not available",
            ),
            (
                "part-of-it",
                StatusCode::BAD_REQUEST,
                "This link is not complete",
            ),
        ] {
            let path = format!("{button}/{id}");
            let (answered, shown) = read(&w, pressed(&path, "old", Some(BROWSER))?).await?;
            assert_eq!((answered, shown[0].as_str()), (status, heading), "{path}");
            if id == page {
                assert!(shown[1].starts_with(refused), "{shown:#?}");
            }

            let answer = build_router(w.state()).oneshot(pressed(&path, "old", None)?);
            let answer = answer.await?;
            assert_eq!(answer.status(), status, "{path}");
            let kind = answer.headers()[header::CONTENT_TYPE].to_str()?;
            assert!(kind.starts_with("application/json"), "{path}: {kind}");
        }
    }
    let created = Some(kind.state(State::Created));
    assert_eq!(w.state_of(kind, record).await?, created);
    Ok(())
}

/// Without the token of its own message, or with one that is over, a page says which kind of
/// record it was for and opens that in the Dashboard. What the record is, where it stands and who
/// answered it are not in it (#18872).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_its_token_a_page_says_only_which_kind_of_record_it_was_for() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Primary", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    let checkout = w.monitor().await?;
    for (kind, moved_to, is_private) in [
        (Kind::Incident, None, false),
        (Kind::Alert, Some(State::Acknowledged), false),
        (Kind::IncidentEpisode, Some(State::Resolved), false),
        (Kind::AlertEpisode, None, true),
    ] {
        let mut record = json!({
            "projectId": PROJECT,
            "title": "Checkout down",
            "description": "Nobody can pay.",
            kind.severity_column(): kind.severity(Severity::Critical),
            "onCallDutyPolicies": policies_json(&[policy]),
        });
        match kind {
            Kind::Incident => record["monitors"] = json!([{ "_id": checkout }]),
            Kind::Alert => record["monitorId"] = json!(checkout),
            Kind::IncidentEpisode | Kind::AlertEpisode => {}
        }
        let record = w.create_row(kind.table(), record).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        if let Some(state) = moved_to {
            w.move_to(kind, record, state, &signed_in(DAN)).await?;
        }
        let table = kind.table();
        let sql =
            format!(r#"UPDATE "{table}" SET "isPrivate" = {is_private} WHERE "_id" = '{record}'"#);
        run_sql(&w.pool, sql).await?;
        w.settle().await;

        // With its token, the page tells of the record as before.
        let links = Links::of(&w, kind, record).await?;
        let page = links.open(&w, "acknowledge-page").await?;
        assert!(page[0].ends_with(" - Checkout down"), "{page:#?}");
        links
            .say_only_the_kind(&w, kind, record, ACKNOWLEDGE_LINK_REFUSED)
            .await?;
    }
    Ok(())
}

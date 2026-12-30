//! Whoever is added to a request sent through a form is known by the name they were added with
//! (#17116), on PostgreSQL: in their row, on the request's page, to the team and in the emails.

use crate::common::mailbox::Mailbox;
use crate::common::{router, send, send_json, user_headers, HttpResponse, TestResult};
use crate::form_ways_in::{FormProject, Target, TestForm, WayIn};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_domain_platform::state::PlatformConfig;
use ou_domain_platform::status_page_subscribers::LiveSubscriberNotifier;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

pub(crate) const ANN: &str = "ann@acme.test";
const KIM: &str = "kim@acme.test";
const LOU: &str = "lou@acme.test";

/// A server with a project that has forms, and the emails it sent.
pub(crate) struct Server {
    pub(crate) project: FormProject,
    pub(crate) router: Router,
    pub(crate) mailbox: Arc<Mailbox>,
    /// Somebody of the team, who may edit the project's incidents.
    user: String,
}

impl Server {
    pub(crate) async fn start() -> TestResult<Option<Self>> {
        let Some(project) = FormProject::start().await? else {
            return Ok(None);
        };
        let mailbox = Arc::new(Mailbox::default());
        let mail = mailbox.mail_service(project.service()?);
        let platform = project.platform()?.with_live_subscriber_notifier(Arc::new(
            LiveSubscriberNotifier::with_mail_service(mail),
        ));
        let user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'dana@acme.test', 'Dana', 'dana', NOW(), NOW())"#,
        )
        .bind(user)
        .execute(&project.pool)
        .await?;
        Ok(Some(Self {
            router: router(Arc::new(platform)),
            project,
            mailbox,
            user: user.to_string(),
        }))
    }
}

/// A request Ann sent through a form of its own, which opened an incident.
pub(crate) struct Request<'a> {
    server: &'a Server,
    way: WayIn,
    pub(crate) form: TestForm,
    incident: Uuid,
    /// Ann's link.
    pub(crate) ann: String,
}

impl<'a> Request<'a> {
    pub(crate) async fn send(server: &'a Server, way: WayIn) -> TestResult<Self> {
        let project = &server.project;
        let form = project
            .add_form("Report a problem", Target::Incident, &[], json!({}))
            .await?;
        let answers = json!({ "title": "Checkout is down", "name": "Ann", "email": ANN });
        let sent = form.submit(&server.router, way, &answers).await?;
        assert_eq!(sent.status, StatusCode::OK, "{way:?}: {}", sent.text()?);
        let ann = sent.json()?["followUp"]["credential"]
            .as_str()
            .ok_or("the request is not followed")?
            .to_string();
        let (incident, _) = project.record_of(&form, Target::Incident).await?;
        Ok(Self {
            server,
            way,
            form,
            incident,
            ann,
        })
    }

    /// What a visitor does with the link they were emailed.
    pub(crate) async fn visitor(
        &self,
        link: &str,
        route: &str,
        mut body: Value,
    ) -> TestResult<HttpResponse> {
        body["access"] = json!({ "credential": link });
        self.form
            .post(&self.server.router, self.way, route, &body)
            .await
    }

    /// The same, for what has to go through.
    pub(crate) async fn does(&self, link: &str, route: &str, body: Value) -> TestResult<Value> {
        let answer = self.visitor(link, route, body).await?;
        let of = format!("{:?}, {route}: {}", self.way, answer.text()?);
        assert_eq!(answer.status, StatusCode::OK, "{of}");
        answer.json()
    }

    /// Adds somebody from the incident's page, as the team does.
    pub(crate) async fn added_by_team(&self, body: &Value) -> TestResult<HttpResponse> {
        self.team("people", body).await
    }

    /// What Dana, of the team, does with the request on the incident's page.
    async fn team(&self, action: &str, body: &Value) -> TestResult<HttpResponse> {
        let project = self.server.project.id.to_string();
        let headers = user_headers(&self.server.user, &project);
        let path = format!("/api/form-follow-up/Incident/{}/{action}", self.incident);
        send_json(&self.server.router, Method::POST, &path, &headers, body).await
    }

    /// What the incident's page shows of the request.
    async fn seen_by_team(&self) -> TestResult<Value> {
        let project = self.server.project.id.to_string();
        let headers = user_headers(&self.server.user, &project);
        let path = format!("/api/form-follow-up/Incident/{}", self.incident);
        let answer = send(&self.server.router, Method::GET, &path, &headers, None).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
        answer.json()
    }

    /// Who follows the request, as their rows say: address and name.
    async fn stored_people(&self) -> TestResult<Vec<(String, Option<String>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "email", "name" FROM "FormSubmissionFollower"
               WHERE "formId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
        )
        .bind(self.form.id)
        .fetch_all(&self.server.project.pool)
        .await?)
    }

    /// The link somebody who was added is emailed.
    pub(crate) async fn link_of(&self, email: &str) -> TestResult<String> {
        let (id, token): (Uuid, String) = sqlx::query_as(
            r#"SELECT "_id", "accessToken" FROM "FormSubmissionFollower"
               WHERE "formId" = $1 AND "email" = $2"#,
        )
        .bind(self.form.id)
        .bind(email)
        .fetch_one(&self.server.project.pool)
        .await?;
        let secret = PlatformConfig::default().encryption_secret;
        Ok(format!(
            "{id}-{}",
            ou_crypto::decrypt_strict(&token, &secret).ok_or("not encrypted with this secret")?
        ))
    }
}

fn person(email: &str, name: &str) -> (String, Option<String>) {
    (email.to_string(), Some(name.to_string()))
}

/// The names of the people `view` shows.
fn names(view: &Value) -> Vec<Option<&str>> {
    let people = view["people"].as_array().into_iter().flatten();
    people.map(|person| person["name"].as_str()).collect()
}

#[tokio::test]
async fn a_person_a_visitor_adds_is_known_by_name() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    for way in [WayIn::Link, WayIn::OwnDomain, WayIn::StatusPage] {
        let request = Request::send(&server, way).await?;
        let kim = json!({ "email": " Kim@acme.test", "name": "  Kim\n  Lee " });
        let answered = request.does(&request.ann, "follow-up/people", kim).await?;
        let stored = request.stored_people().await?;
        assert_eq!(
            stored,
            [person(ANN, "Ann"), person(KIM, "Kim Lee")],
            "{way:?}"
        );

        // Everybody who opens the request afterwards, and the team on the incident's page.
        let kim = request.link_of(KIM).await?;
        let of_ann = request.does(&request.ann, "follow-up", json!({})).await?;
        let of_kim = request.does(&kim, "follow-up", json!({})).await?;
        for view in [answered, of_ann, of_kim, request.seen_by_team().await?] {
            assert_eq!(
                names(&view),
                [Some("Ann"), Some("Kim Lee")],
                "{way:?}: {view}"
            );
        }

        // What Kim writes is Kim Lee's, in the thread and in the email Ann gets of it.
        server.mailbox.take();
        let message = json!({ "answers": { "message": "It is back" } });
        request.does(&kim, "follow-up/reply", message).await?;
        let thread = request.does(&request.ann, "follow-up", json!({})).await?;
        for view in [thread, request.seen_by_team().await?] {
            assert_eq!(view["messages"][0]["authorName"], "Kim Lee", "{way:?}");
        }
        let emails = server.mailbox.take();
        assert_eq!(emails.len(), 1, "{way:?}");
        assert_eq!(emails[0].to, ANN);
        let says = "Kim Lee wrote on a request you follow";
        assert!(emails[0].html.contains(says), "{way:?}: {}", emails[0].html);

        // Whom Kim adds reads who added them, and has no name when none was given.
        let lou = json!({ "email": LOU, "name": " " });
        request.does(&kim, "follow-up/people", lou).await?;
        assert_eq!(
            request.stored_people().await?.pop(),
            Some((LOU.to_string(), None))
        );
        let emails = server.mailbox.take();
        assert_eq!(emails.len(), 1, "{way:?}");
        assert_eq!(emails[0].to, LOU);
        let says = "Kim Lee added you to the people following a request";
        assert!(emails[0].html.contains(says), "{way:?}: {}", emails[0].html);
    }
    Ok(())
}

/// Whoever cannot be added is refused in the same words on the form's page and on the incident's,
/// the ones the pages have in every language, before anybody is stored or emailed.
#[tokio::test]
async fn a_person_who_cannot_be_added_is_refused_in_the_words_the_page_knows() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let request = Request::send(&server, WayIn::Link).await?;
    server.mailbox.take();
    let refused = async |body: Value, words: &str| -> TestResult {
        let by_visitor = request
            .visitor(&request.ann, "follow-up/people", body.clone())
            .await?;
        for answer in [by_visitor, request.added_by_team(&body).await?] {
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(answer.json()?["message"], words, "{body}");
        }
        Ok(())
    };

    // A page counts a letter outside the first 65,536 as two.
    let outside = |letters: usize| "\u{1d542}".repeat(letters);
    let too_long = "A name cannot be more than 100 characters.";
    refused(json!({ "email": KIM, "name": "k".repeat(101) }), too_long).await?;
    refused(json!({ "email": KIM, "name": outside(51) }), too_long).await?;
    refused(json!({ "email": KIM, "name": 7 }), too_long).await?;
    let no_address = "Enter one email address, such as jane@example.com.";
    refused(json!({ "name": "Kim Lee" }), no_address).await?;
    refused(json!({ "email": format!("{KIM}, {LOU}") }), no_address).await?;
    refused(json!({ "email": "kim\"@acme.test" }), no_address).await?;
    let follows = "That person is already following this request.";
    refused(json!({ "email": "Ann@acme.test" }), follows).await?;
    assert_eq!(request.stored_people().await?, [person(ANN, "Ann")]);
    assert!(server.mailbox.take().is_empty());

    // The longest names that are taken.
    let kim = json!({ "email": KIM, "name": outside(50) });
    request.does(&request.ann, "follow-up/people", kim).await?;
    let lou = json!({ "email": LOU, "name": "l".repeat(100) });
    let added = request.added_by_team(&lou).await?;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text()?);
    let people = [
        person(ANN, "Ann"),
        person(KIM, &outside(50)),
        person(LOU, &"l".repeat(100)),
    ];
    assert_eq!(request.stored_people().await?, people);

    // Twenty follow it, and there is no room for one more.
    sqlx::query(
        r#"INSERT INTO "FormSubmissionFollower" ("_id", "version", "projectId", "formId",
               "formSubmissionId", "email", "isSubmitter", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, "projectId", "formId", "formSubmissionId",
                  'person' || number || '@acme.test', FALSE, NOW(), NOW()
           FROM "FormSubmissionFollower", generate_series(4, 20) number
           WHERE "email" = $1"#,
    )
    .bind(ANN)
    .execute(&server.project.pool)
    .await?;
    server.mailbox.take();
    let full = "A request can have at most 20 people following it.";
    refused(json!({ "email": "mia@acme.test" }), full).await?;
    assert_eq!(request.stored_people().await?.len(), 20);
    assert!(server.mailbox.take().is_empty());
    Ok(())
}

/// Anybody may follow a request: they read a teammate's name, or that it was the team where the
/// teammate gave none, on the request's page and in their emails, and never an address.
#[tokio::test]
async fn whoever_follows_a_request_reads_no_teammates_address() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let request = Request::send(&server, WayIn::Link).await?;
    for (turn, (name, said)) in [("Dana", "Dana"), (" ", "The team")]
        .into_iter()
        .enumerate()
    {
        sqlx::query(r#"UPDATE "User" SET "name" = $1 WHERE "email" = 'dana@acme.test'"#)
            .bind(name)
            .execute(&server.project.pool)
            .await?;
        server.mailbox.take();

        let reply = json!({ "message": "We are on it" });
        let replied = request.team("reply", &reply).await?;
        assert_eq!(replied.status, StatusCode::OK, "{}", replied.text()?);
        let added = json!({ "email": format!("lou{turn}@acme.test"), "name": "Lou" });
        let added = request.added_by_team(&added).await?;
        assert_eq!(added.status, StatusCode::OK, "{}", added.text()?);

        let thread = request.does(&request.ann, "follow-up", json!({})).await?;
        assert_eq!(thread["messages"][turn]["authorName"], said, "{thread}");
        assert!(!thread.to_string().contains("dana@acme.test"), "{thread}");

        let emails = server.mailbox.take();
        let of = |to: &str| emails.iter().find(|email| email.to == to);
        let reply = of(ANN).ok_or("Ann got no email of the reply")?;
        let wrote = format!("{said} wrote on a request you follow");
        assert!(reply.html.contains(&wrote), "{}", reply.html);
        let added = of(&format!("lou{turn}@acme.test")).ok_or("Lou got no email")?;
        let welcome = format!("{said} added you to the people following a request");
        assert!(added.html.contains(&welcome), "{}", added.html);
        for email in &emails {
            assert!(!email.html.contains("dana@acme.test"), "{}", email.html);
        }
    }
    Ok(())
}

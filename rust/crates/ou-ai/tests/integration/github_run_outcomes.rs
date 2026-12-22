//! `AIAgent:ReportGitHubRunOutcomes` (Node's `GitHubRunOutcomeSweep` and `GitHubRunReply`)
//! over a PostgreSQL database of the test's own and a GitHub of its own: a finished GitHub
//! run gets its answer in its thread once, in Node's words; GitHub being down holds it back
//! and it lands later; a write GitHub refuses for good marks it; and nothing is written for
//! an installation no longer bound to the run's project.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_ai::code_fix::github_run_outcome_sweep::{GitHubRunOutcomeSweep, SweepReport};
use ou_ai::code_fix::github_run_reply::{iso_time, RUNS_AWAITING_REPORT_SQL};
use ou_code_host::github::reply_composer::SIGNATURE;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DASHBOARD: &str = "https://oneuptime.example.com/dashboard";

/// A GitHub of the test's own, on a local port, answering as GitHub's REST API does. What
/// it answers a comment, an edit or a token is set by the test; every request is kept.
mod fake_github {
    use std::sync::Arc;

    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    use axum::{Json, Router};
    use base64::Engine as _;
    use ou_ai::GitHubApp;
    use parking_lot::Mutex;
    use serde_json::{json, Value};

    /// One request GitHub was sent.
    #[derive(Debug, Clone)]
    pub struct Seen {
        pub method: String,
        pub path: String,
        pub authorization: String,
        pub body: Value,
    }

    /// What GitHub answers a request: a status, a body and headers.
    #[derive(Debug, Clone)]
    pub struct Answer {
        pub status: u16,
        pub body: Value,
        pub headers: Vec<(&'static str, String)>,
    }

    impl Answer {
        pub fn of(status: u16, body: Value) -> Self {
            Self {
                status,
                body,
                headers: Vec::new(),
            }
        }
    }

    #[derive(Default)]
    struct Answers {
        token: Option<Answer>,
        comment: Option<Answer>,
        edit: Option<Answer>,
    }

    #[derive(Clone, Default)]
    pub struct FakeGitHub {
        seen: Arc<Mutex<Vec<Seen>>>,
        answers: Arc<Mutex<Answers>>,
    }

    fn respond(answer: Answer) -> Response {
        let mut response = (
            StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(answer.body),
        )
            .into_response();
        for (name, value) in answer.headers {
            if let Ok(value) = HeaderValue::from_str(&value) {
                response
                    .headers_mut()
                    .insert(HeaderName::from_static(name), value);
            }
        }
        response
    }

    impl FakeGitHub {
        /// Every request GitHub was sent.
        pub fn seen(&self) -> Vec<Seen> {
            self.seen.lock().clone()
        }

        /// What was asked of the repositories: comments, edits and reactions.
        pub fn writes(&self) -> Vec<Seen> {
            self.seen()
                .into_iter()
                .filter(|seen| seen.path.starts_with("/repos/"))
                .collect()
        }

        /// Answers every token request so from now on (`None`: a token).
        pub fn answer_tokens(&self, answer: Option<Answer>) {
            self.answers.lock().token = answer;
        }

        /// Answers every new comment so from now on (`None`: posted).
        pub fn answer_comments(&self, answer: Option<Answer>) {
            self.answers.lock().comment = answer;
        }

        /// Answers every edit so from now on (`None`: edited).
        pub fn answer_edits(&self, answer: Option<Answer>) {
            self.answers.lock().edit = answer;
        }

        fn answer(&self, method: &Method, path: &str) -> Answer {
            let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            let answers = self.answers.lock();
            match (method.as_str(), segments.as_slice()) {
                ("POST", ["app", "installations", installation, "access_tokens"]) => answers
                    .token
                    .clone()
                    .unwrap_or_else(|| {
                        Answer::of(
                            201,
                            json!({ "token": format!("ghs_conversation_{installation}"), "expires_at": "2099-01-01T00:00:00Z" }),
                        )
                    }),
                ("POST", ["repos", _, _, "issues", _, "comments"]) => answers
                    .comment
                    .clone()
                    .unwrap_or_else(|| Answer::of(201, json!({ "id": 9001, "body": "" }))),
                ("PATCH", ["repos", _, _, "issues", "comments", id]) => {
                    answers.edit.clone().unwrap_or_else(|| {
                        Answer::of(200, json!({ "id": id.parse::<i64>().unwrap_or(0) }))
                    })
                }
                ("POST", ["repos", _, _, "issues" | "pulls", ..]) if path.ends_with("/reactions") => {
                    Answer::of(201, json!({ "id": 1, "content": "rocket" }))
                }
                _ => Answer::of(404, json!({ "message": "Not Found" })),
            }
        }

        /// Serves this GitHub, and answers the App that asks it.
        pub async fn serve(&self) -> Result<GitHubApp, Box<dyn std::error::Error>> {
            async fn github(
                State(fake): State<FakeGitHub>,
                method: Method,
                uri: Uri,
                headers: HeaderMap,
                body: Bytes,
            ) -> Response {
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                fake.seen.lock().push(Seen {
                    method: method.to_string(),
                    path: uri.path().to_string(),
                    authorization: headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_string(),
                    body,
                });
                respond(fake.answer(&method, uri.path()))
            }

            let router = Router::new().fallback(github).with_state(self.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let address = listener.local_addr()?;
            tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });
            let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
                .map_err(|_| "could not make an RSA key")?;
            let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode the key")?;
            let pem = format!(
                "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                base64::engine::general_purpose::STANDARD.encode(der.as_ref())
            );
            Ok(GitHubApp::new("10001", pem).with_api_base(format!("http://{address}")))
        }
    }
}

use fake_github::{Answer, FakeGitHub};

/// A database of the test's own, a project bound to the installation `4242`, and its
/// repository `acme/web`.
struct World {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    project_id: Uuid,
    repository_id: Uuid,
}

impl World {
    async fn new() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: ["github", "run", "outcomes"].join("-"),
                ..PgServiceConfig::default()
            },
        ));
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
               VALUES ($1, 1, 'Shop', $2, '4242')"#,
        )
        .bind(project_id)
        .bind(format!("shop-{project_id}"))
        .execute(&pool)
        .await?;
        let repository_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId")
               VALUES ($1, 1, $2, 'web', $3, 'GitHub', 'acme', 'web', 'main', '4242')"#,
        )
        .bind(repository_id)
        .bind(project_id)
        .bind(format!("web-{repository_id}"))
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            project_id,
            repository_id,
        }))
    }

    /// The `taskContext` the webhook stores for `command` on the issue or pull request
    /// `number`, with `extra` in its `github`.
    fn conversation(&self, command: &str, number_key: &str, number: i64, extra: Value) -> Value {
        let mut github = json!({
            "codeRepositoryId": self.repository_id.to_string(),
            "installationId": "4242",
            "organizationName": "acme",
            "repositoryName": "web",
            "commandType": command,
            "instruction": "please fix the cart",
            number_key: number,
        });
        if let (Some(github), Some(extra)) = (github.as_object_mut(), extra.as_object()) {
            github.extend(extra.clone());
        }
        json!({ "github": github, "traceId": "kept-beside-github" })
    }

    /// A GitHub run of `task_type` that ended `status` at `completed_at`.
    async fn finished_run(
        &self,
        task_type: &str,
        status: &str,
        completed_at: DateTime<Utc>,
        error_message: Option<&str>,
        task_context: Value,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "codeRepositoryId", "runType", "status", "codeFixTaskType", "taskContext", "completedAt", "errorMessage")
               VALUES ($1, 1, $2, $3, 'CodeFix', $4, $5, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.repository_id)
        .bind(status)
        .bind(task_type)
        .bind(task_context)
        .bind(completed_at)
        .bind(error_message)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The pull request `number` the run recorded.
    async fn recorded_pull_request(&self, run_id: Uuid, number: i32) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title", "pullRequestUrl", "pullRequestNumber")
               VALUES ($1, 1, $2, $3, $4, 'Fix the cart total', $5, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project_id)
        .bind(self.repository_id)
        .bind(run_id)
        .bind(format!("https://github.com/acme/web/pull/{number}"))
        .bind(number)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The run's `taskContext` as stored.
    async fn task_context(&self, run_id: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
        let context: Option<Value> =
            sqlx::query_scalar(r#"SELECT "taskContext" FROM "AIRun" WHERE "_id" = $1"#)
                .bind(run_id)
                .fetch_one(&self.pool)
                .await?;
        Ok(context.unwrap_or(Value::Null))
    }

    fn sweep(&self, github_app: Option<ou_ai::GitHubApp>) -> GitHubRunOutcomeSweep {
        GitHubRunOutcomeSweep::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            github_app.map(Arc::new),
            DASHBOARD,
        )
    }

    fn run_url(&self, run_id: Uuid) -> String {
        format!("{DASHBOARD}/{}/code/tasks/{run_id}", self.project_id)
    }
}

fn keep_going() -> bool {
    true
}

async fn sweep_at(
    sweep: &GitHubRunOutcomeSweep,
    now: DateTime<Utc>,
) -> Result<SweepReport, Box<dyn std::error::Error>> {
    Ok(sweep.sweep_once(now, &keep_going).await?)
}

fn is_reported(context: &Value) -> bool {
    context["github"]["reportedToGitHubAt"]
        .as_str()
        .is_some_and(|at| !at.is_empty())
}

#[tokio::test]
async fn a_finished_github_run_gets_one_answer_in_nodes_words_and_is_not_answered_twice(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sweep = world.sweep(Some(github.serve().await?));
    let now = Utc::now();
    let run = world
        .finished_run(
            "GitHubIssueFix",
            "Completed",
            now - Duration::minutes(3),
            None,
            world.conversation(
                "Implement",
                "issueNumber",
                9,
                json!({ "triggerCommentId": 555, "triggerCommentKind": "IssueComment" }),
            ),
        )
        .await?;
    world.recorded_pull_request(run, 41).await?;

    let report = sweep_at(&sweep, now).await?;
    assert_eq!(report.answered, 1, "{report:?}");
    assert_eq!(report.failed, 0, "{report:?}");

    // The token can write the conversation and nothing else.
    let token_requests: Vec<_> = github
        .seen()
        .into_iter()
        .filter(|seen| seen.path == "/app/installations/4242/access_tokens")
        .collect();
    assert_eq!(token_requests.len(), 1);
    assert_eq!(
        token_requests[0].body,
        json!({ "permissions": { "issues": "write", "pull_requests": "write", "metadata": "read" } })
    );
    assert!(token_requests[0].authorization.starts_with("Bearer ey"));

    // One comment, in Node's words, then a rocket on the comment that asked.
    let writes = github.writes();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert_eq!(writes[0].method, "POST");
    assert_eq!(writes[0].path, "/repos/acme/web/issues/9/comments");
    assert_eq!(writes[0].authorization, "Bearer ghs_conversation_4242");
    assert_eq!(
        writes[0].body,
        json!({
            "body": format!(
                "✅ **Done** — working on this issue.\n\nOpened #41 — https://github.com/acme/web/pull/41\n\n[View the full run in OneUptime]({}).\n\n{SIGNATURE}",
                world.run_url(run)
            )
        })
    );
    assert_eq!(
        writes[1].path,
        "/repos/acme/web/issues/comments/555/reactions"
    );
    assert_eq!(writes[1].body, json!({ "content": "rocket" }));

    // Marked, with everything else the run kept left as it was.
    let context = world.task_context(run).await?;
    assert!(is_reported(&context), "{context}");
    assert_eq!(context["traceId"], json!("kept-beside-github"));
    assert_eq!(
        context["github"]["instruction"],
        json!("please fix the cart")
    );
    assert_eq!(context["github"]["issueNumber"], json!(9));

    // The next tick reads nothing and writes nothing.
    let again = sweep_at(&sweep, now + Duration::minutes(1)).await?;
    assert_eq!(again, SweepReport::default());
    assert_eq!(github.writes().len(), 2);
    Ok(())
}

#[tokio::test]
async fn each_ending_is_told_in_its_own_words_editing_the_acknowledgement_when_there_is_one(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sweep = world.sweep(Some(github.serve().await?));
    let now = Utc::now();
    // Failed, with an acknowledgement to edit.
    let failed = world
        .finished_run(
            "GitHubIssueFix",
            "Error",
            now - Duration::minutes(30),
            Some("The build failed:\n@oneuptime implement"),
            world.conversation(
                "Implement",
                "issueNumber",
                9,
                json!({ "acknowledgementCommentId": 700 }),
            ),
        )
        .await?;
    // Found nothing to change, its review comment answered with a confused reaction.
    let nothing = world
        .finished_run(
            "GitHubPullRequestReview",
            "NoFixFound",
            now - Duration::minutes(20),
            None,
            world.conversation(
                "Review",
                "pullRequestNumber",
                7,
                json!({ "triggerCommentId": 66, "triggerCommentKind": "ReviewComment" }),
            ),
        )
        .await?;
    // Cancelled, its review answered on the pull request.
    let cancelled = world
        .finished_run(
            "GitHubPullRequestRevision",
            "Cancelled",
            now - Duration::minutes(10),
            None,
            world.conversation(
                "Revise",
                "pullRequestNumber",
                7,
                json!({ "triggerCommentId": 77, "triggerCommentKind": "Review" }),
            ),
        )
        .await?;

    let report = sweep_at(&sweep, now).await?;
    assert_eq!(report.answered, 3, "{report:?}");
    let writes = github.writes();
    let sent: Vec<(String, String)> = writes
        .iter()
        .map(|seen| (seen.method.clone(), seen.path.clone()))
        .collect();
    // The longest waiting first.
    assert_eq!(
        sent,
        vec![
            (
                "PATCH".to_string(),
                "/repos/acme/web/issues/comments/700".to_string()
            ),
            (
                "POST".to_string(),
                "/repos/acme/web/issues/7/comments".to_string()
            ),
            (
                "POST".to_string(),
                "/repos/acme/web/pulls/comments/66/reactions".to_string()
            ),
            (
                "POST".to_string(),
                "/repos/acme/web/issues/7/comments".to_string()
            ),
            (
                "POST".to_string(),
                "/repos/acme/web/issues/7/reactions".to_string()
            ),
        ]
    );
    assert_eq!(
        writes[0].body["body"],
        json!(format!(
            "❌ **I could not finish this one.**\n\n> The build failed:\n> @oneuptime implement\n\n[View the run in OneUptime]({}) for the full log.\n\n{SIGNATURE}",
            world.run_url(failed)
        ))
    );
    assert_eq!(
        writes[1].body["body"],
        json!(format!(
            "🔍 **I looked, and I do not have a change worth proposing here.**\n\n> The agent finished without editing a file.\n\nTell me more about what you want and I will try again. [View the run]({}).\n\n{SIGNATURE}",
            world.run_url(nothing)
        ))
    );
    assert_eq!(writes[2].body, json!({ "content": "confused" }));
    assert_eq!(
        writes[3].body["body"],
        json!(format!(
            "🛑 **Cancelled** before this finished.\n\nAnything already pushed stays pushed — cancelling stops what comes next, it does not undo what happened.\n\n[See how far it got]({}).\n\n{SIGNATURE}",
            world.run_url(cancelled)
        ))
    );
    assert_eq!(writes[4].body, json!({ "content": "confused" }));
    for run in [failed, nothing, cancelled] {
        assert!(is_reported(&world.task_context(run).await?));
    }
    Ok(())
}

#[tokio::test]
async fn a_deleted_acknowledgement_is_answered_with_a_new_comment_and_a_finished_review_says_so(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    github.answer_edits(Some(Answer::of(404, json!({ "message": "Not Found" }))));
    let sweep = world.sweep(Some(github.serve().await?));
    let now = Utc::now();
    let run = world
        .finished_run(
            "GitHubPullRequestReview",
            "Completed",
            now - Duration::minutes(5),
            None,
            world.conversation(
                "Review",
                "pullRequestNumber",
                7,
                json!({ "acknowledgementCommentId": 800 }),
            ),
        )
        .await?;

    let report = sweep_at(&sweep, now).await?;
    assert_eq!(report.answered, 1, "{report:?}");
    let writes = github.writes();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert_eq!(writes[0].method, "PATCH");
    assert_eq!(writes[1].path, "/repos/acme/web/issues/7/comments");
    assert_eq!(
        writes[1].body["body"],
        json!(format!(
            "✅ **Done** — reviewing this pull request.\n\nMy review is posted on this pull request.\n\n[View the full run in OneUptime]({}).\n\n{SIGNATURE}",
            world.run_url(run)
        ))
    );
    assert!(is_reported(&world.task_context(run).await?));
    Ok(())
}

#[tokio::test]
async fn github_down_holds_the_answer_back_two_then_five_minutes_and_it_lands_when_back(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    github.answer_comments(Some(Answer::of(502, json!({ "message": "Bad Gateway" }))));
    let sweep = world.sweep(Some(github.serve().await?));
    let now = Utc::now();
    let run = world
        .finished_run(
            "GitHubIssueFix",
            "Completed",
            now - Duration::minutes(1),
            None,
            world.conversation(
                "Implement",
                "issueNumber",
                9,
                json!({ "openedPullRequestUrls": ["https://github.com/acme/web/pull/52", "https://github.com/evil/web/pull/1"] }),
            ),
        )
        .await?;

    let first = sweep_at(&sweep, now).await?;
    assert_eq!(first.deferred, 1, "{first:?}");
    let context = world.task_context(run).await?;
    assert!(!is_reported(&context), "{context}");
    assert_eq!(context["github"]["outcomeReportAttempts"], json!(1));
    assert_eq!(
        context["github"]["nextOutcomeReportAt"],
        json!(iso_time(now + Duration::minutes(2)))
    );
    assert_eq!(context["traceId"], json!("kept-beside-github"));

    // Not due a minute later: nothing is asked.
    let before = github.writes().len();
    let waiting = sweep_at(&sweep, now + Duration::minutes(1)).await?;
    assert_eq!(waiting, SweepReport::default());
    assert_eq!(github.writes().len(), before);

    // Due, and still down: five more minutes.
    let second_at = now + Duration::minutes(2);
    let second = sweep_at(&sweep, second_at).await?;
    assert_eq!(second.deferred, 1, "{second:?}");
    let context = world.task_context(run).await?;
    assert_eq!(context["github"]["outcomeReportAttempts"], json!(2));
    assert_eq!(
        context["github"]["nextOutcomeReportAt"],
        json!(iso_time(second_at + Duration::minutes(5)))
    );

    // A rate limit that asks for half an hour is waited out, past the 15-minute step.
    github.answer_comments(Some(Answer {
        headers: vec![("retry-after", "1800".to_string())],
        ..Answer::of(
            403,
            json!({ "message": "You have exceeded a secondary rate limit." }),
        )
    }));
    let third_at = second_at + Duration::minutes(5);
    let third = sweep_at(&sweep, third_at).await?;
    assert_eq!(third.deferred, 1, "{third:?}");
    let context = world.task_context(run).await?;
    assert_eq!(context["github"]["outcomeReportAttempts"], json!(3));
    assert_eq!(
        context["github"]["nextOutcomeReportAt"],
        json!(iso_time(third_at + Duration::minutes(30)))
    );
    let still_waiting = sweep_at(&sweep, third_at + Duration::minutes(15)).await?;
    assert_eq!(still_waiting, SweepReport::default());

    // GitHub is back: the answer lands, naming the pull request the worker reported for
    // this repository only.
    github.answer_comments(None);
    let back_at = third_at + Duration::minutes(30);
    let back = sweep_at(&sweep, back_at).await?;
    assert_eq!(back.answered, 1, "{back:?}");
    let posted: Vec<_> = github
        .writes()
        .into_iter()
        .filter(|seen| seen.path == "/repos/acme/web/issues/9/comments")
        .collect();
    assert_eq!(posted.len(), 4);
    assert_eq!(
        posted[3].body["body"],
        json!(format!(
            "✅ **Done** — working on this issue.\n\nOpened #52 — https://github.com/acme/web/pull/52\n\n[View the full run in OneUptime]({}).\n\n{SIGNATURE}",
            world.run_url(run)
        ))
    );
    assert!(is_reported(&world.task_context(run).await?));
    Ok(())
}

#[tokio::test]
async fn a_write_refused_for_good_marks_the_run_and_is_not_tried_again() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    github.answer_comments(Some(Answer::of(
        403,
        json!({ "message": "Repository was archived so is read-only." }),
    )));
    let sweep = world.sweep(Some(github.serve().await?));
    let now = Utc::now();
    let archived = world
        .finished_run(
            "GitHubIssueFix",
            "Error",
            now - Duration::minutes(2),
            Some("Timed out"),
            world.conversation("Implement", "issueNumber", 9, json!({})),
        )
        .await?;

    let report = sweep_at(&sweep, now).await?;
    assert_eq!(report.refused_for_good, 1, "{report:?}");
    assert_eq!(github.writes().len(), 1);
    let context = world.task_context(archived).await?;
    assert!(is_reported(&context), "{context}");
    assert!(context["github"].get("outcomeReportAttempts").is_none());

    // A permission the installation never granted is refused for good too.
    github.answer_comments(None);
    github.answer_tokens(Some(Answer::of(
        422,
        json!({ "message": "The permissions requested are not granted to this installation." }),
    )));
    let ungranted = world
        .finished_run(
            "GitHubIssueFix",
            "Completed",
            now - Duration::minutes(1),
            None,
            world.conversation("Implement", "issueNumber", 10, json!({})),
        )
        .await?;
    let refused = sweep_at(&sweep, now + Duration::minutes(1)).await?;
    assert_eq!(refused.refused_for_good, 1, "{refused:?}");
    assert!(is_reported(&world.task_context(ungranted).await?));

    // Neither is read again.
    let writes = github.writes().len();
    let tokens = github.seen().len();
    assert_eq!(
        sweep_at(&sweep, now + Duration::minutes(30)).await?,
        SweepReport::default()
    );
    assert_eq!(github.writes().len(), writes);
    assert_eq!(github.seen().len(), tokens);
    Ok(())
}

#[tokio::test]
async fn an_installation_no_longer_bound_to_the_project_writes_nothing() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    // The project was connected to another installation since the run started.
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = '9999' WHERE "_id" = $1"#)
        .bind(world.project_id)
        .execute(&world.pool)
        .await?;
    let github = FakeGitHub::default();
    let sweep = world.sweep(Some(github.serve().await?));
    let now = Utc::now();
    let run = world
        .finished_run(
            "GitHubIssueFix",
            "Completed",
            now - Duration::minutes(2),
            None,
            world.conversation(
                "Implement",
                "issueNumber",
                9,
                json!({ "triggerCommentId": 5 }),
            ),
        )
        .await?;

    let report = sweep_at(&sweep, now).await?;
    assert_eq!(report.not_bound, 1, "{report:?}");
    // Not even a token is asked for.
    assert!(github.seen().is_empty(), "{:?}", github.seen());
    assert!(is_reported(&world.task_context(run).await?));
    Ok(())
}

#[tokio::test]
async fn only_finished_github_runs_of_the_last_day_are_read_and_an_unusable_one_is_marked(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sweep = world.sweep(Some(github.serve().await?));
    let now = Utc::now();
    // Names an issue and a pull request: no conversation to answer.
    let unusable = world
        .finished_run(
            "GitHubIssueFix",
            "Error",
            now - Duration::minutes(2),
            None,
            world.conversation(
                "Implement",
                "issueNumber",
                9,
                json!({ "pullRequestNumber": 7 }),
            ),
        )
        .await?;
    // A day and more ago; still running; not a GitHub recipe.
    let old = world
        .finished_run(
            "GitHubIssueFix",
            "Completed",
            now - Duration::hours(25),
            None,
            world.conversation("Implement", "issueNumber", 9, json!({})),
        )
        .await?;
    let running = world
        .finished_run(
            "GitHubIssueFix",
            "Running",
            now - Duration::minutes(2),
            None,
            world.conversation("Implement", "issueNumber", 9, json!({})),
        )
        .await?;
    let other_recipe = world
        .finished_run(
            "FixException",
            "Completed",
            now - Duration::minutes(2),
            None,
            world.conversation("Implement", "issueNumber", 9, json!({})),
        )
        .await?;

    let report = sweep_at(&sweep, now).await?;
    assert_eq!(report.unusable, 1, "{report:?}");
    assert_eq!(report.handled(), 1, "{report:?}");
    assert!(github.seen().is_empty());
    let marked = world.task_context(unusable).await?;
    assert!(is_reported(&marked), "{marked}");
    for untouched in [old, running, other_recipe] {
        assert!(!is_reported(&world.task_context(untouched).await?));
    }
    Ok(())
}

#[tokio::test]
async fn with_no_github_app_the_answer_waits_rather_than_being_lost() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let sweep = world.sweep(None);
    let now = Utc::now();
    let run = world
        .finished_run(
            "GitHubIssueFix",
            "Completed",
            now - Duration::minutes(2),
            None,
            world.conversation("Implement", "issueNumber", 9, json!({})),
        )
        .await?;
    let report = sweep_at(&sweep, now).await?;
    assert_eq!(report.deferred, 1, "{report:?}");
    let context = world.task_context(run).await?;
    assert!(!is_reported(&context));
    assert_eq!(context["github"]["outcomeReportAttempts"], json!(1));
    Ok(())
}

#[tokio::test]
async fn the_sweeps_read_is_served_by_the_partial_index_of_runs_awaiting_report() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let mut connection = world.pool.acquire().await?;
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *connection)
        .await?;
    // The query is this crate's own constant: nothing of a caller's is in it.
    let explain = sqlx::AssertSqlSafe(format!("EXPLAIN (FORMAT JSON) {RUNS_AWAITING_REPORT_SQL}"));
    let plan: Value = sqlx::query_scalar(explain)
        .bind(Utc::now() - Duration::hours(24))
        .bind(iso_time(Utc::now()))
        .bind(100_i64)
        .fetch_one(&mut *connection)
        .await?;
    assert!(
        plan.to_string().contains("IDX_9fbe9136e250ffab4db732267b"),
        "{plan}"
    );
    Ok(())
}

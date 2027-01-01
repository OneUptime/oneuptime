//! Who reads a status page, a public dashboard, a form shown on a status page and a form's
//! follow-up, answered from a PostgreSQL database of the test's own as Node answers them: by
//! the page's allow list, its readers' sign-in, its project, and the record's own permissions.
use crate::common;
use std::sync::Arc;

use crate::common::statements::Statements;
use crate::common::{
    api_key_headers, api_key_holding, member_headers, resolver, send, send_json, user_headers,
    HttpResponse, TestResult,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, SubsecRound, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PermissionScope, UserPermission, UserTenantAccessPermission};
use ou_domain_platform::state::{
    FormRecord, InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore, StatusPageDomainRecord, StatusPageRecord,
};
use ou_domain_platform::status_page_content::StatusPageGenerations;
use ou_domain_platform::status_pages_forms::{FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE};
use ou_domain_platform::testing::TwinStore;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

const ALLOWED: &str = "203.0.113.7";
const ELSEWHERE: &str = "198.51.100.20";

struct Platform {
    router: Router,
    store: Arc<TwinStore>,
    state: Arc<PlatformDomainState>,
}

fn platform(pool: &PgPool) -> Platform {
    composed(pool, |state| state)
}

/// The platform over a database, composed further by `compose`.
fn composed(
    pool: &PgPool,
    compose: impl FnOnce(PlatformDomainState) -> PlatformDomainState,
) -> Platform {
    let config = PlatformConfig::default();
    let store = TwinStore::over(pool.clone(), &config);
    let state = Arc::new(compose(PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    )));
    Platform {
        router: common::router(Arc::clone(&state)),
        store,
        state,
    }
}

impl Platform {
    async fn get(&self, uri: &str, headers: &[(&str, &str)]) -> TestResult<HttpResponse> {
        send(&self.router, Method::GET, uri, headers, None).await
    }

    async fn post(
        &self,
        uri: &str,
        headers: &[(&str, &str)],
        body: &Value,
    ) -> TestResult<HttpResponse> {
        send_json(&self.router, Method::POST, uri, headers, body).await
    }

    /// The cookie of a private user signed in to a page, a dashboard or a form: its signed
    /// token, and the session it names in `table`.
    async fn sign_in(
        &self,
        kind: &Readers,
        project: &str,
        resource: &str,
        email: &str,
        extra: Value,
    ) -> TestResult<String> {
        let (user, session) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        self.store
            .seed_row(
                kind.users,
                json!({ "_id": user, "projectId": project, kind.owner: resource, "email": email }),
            )
            .await?;
        let mut row = Map::from_iter([
            ("_id".to_string(), json!(session)),
            ("projectId".to_string(), json!(project)),
            (kind.owner.to_string(), json!(resource)),
            (kind.user_column.to_string(), json!(user)),
            ("refreshToken".to_string(), json!(session)),
            (
                "refreshTokenExpiresAt".to_string(),
                json!((Utc::now() + Duration::days(7)).to_rfc3339()),
            ),
            ("isRevoked".to_string(), json!(false)),
            ("createdAt".to_string(), json!(Utc::now().to_rfc3339())),
        ]);
        if let Value::Object(extra) = extra {
            row.extend(extra);
        }
        self.store
            .seed_row(kind.sessions, Value::Object(row))
            .await?;
        let now = self.state.config.now().timestamp();
        let token = ou_crypto::sign_hs256_jwt(
            &json!({
                "userId": user,
                "sessionId": session,
                kind.owner: resource,
                // A token says what it likes: the address is read from the private user.
                "email": "somebody-else@acme.test",
                "purpose": kind.purpose,
                "iat": now,
                "exp": now + 900,
            }),
            &self.state.config.token_signing_key,
        )?;
        Ok(format!("{}{resource}={token}", kind.cookie))
    }
}

/// Where a kind of page keeps its private users and their sessions.
struct Readers {
    users: &'static str,
    sessions: &'static str,
    owner: &'static str,
    user_column: &'static str,
    cookie: &'static str,
    purpose: &'static str,
}

const PAGE_READERS: Readers = Readers {
    users: "StatusPagePrivateUser",
    sessions: "StatusPagePrivateUserSession",
    owner: "statusPageId",
    user_column: "statusPagePrivateUserId",
    cookie: "user-token-",
    purpose: "status-page-session",
};

const FORM_READERS: Readers = Readers {
    users: "FormPrivateUser",
    sessions: "FormPrivateUserSession",
    owner: "formId",
    user_column: "formPrivateUserId",
    cookie: "form-private-user-token-",
    purpose: "form-private-user-session",
};

const DASHBOARD_READERS: Readers = Readers {
    users: "DashboardPrivateUser",
    sessions: "DashboardPrivateUserSession",
    owner: "dashboardId",
    user_column: "dashboardPrivateUserId",
    cookie: "dashboard-private-user-token-",
    purpose: "dashboard-private-user-session",
};

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn message(answer: &HttpResponse) -> TestResult<String> {
    let body = answer.json()?;
    Ok(body["message"]
        .as_str()
        .or_else(|| body["error"].as_str())
        .unwrap_or_default()
        .to_string())
}

fn status_page(id: &str, project: &str, is_public: bool) -> StatusPageRecord {
    StatusPageRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: "Acme Status".to_string(),
        is_public,
        show_announcements: true,
        show_scheduled_maintenance_events: true,
        is_search_engine_indexing_enabled: true,
        domains: vec![StatusPageDomainRecord {
            full_domain: format!("{}.status.test", id.replace('-', "")),
            is_cname_verified: true,
            is_ssl_provisioned: true,
            ..StatusPageDomainRecord::default()
        }],
        ..StatusPageRecord::default()
    }
}

fn form(id: &str, project: &str) -> FormRecord {
    FormRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        share_key: Uuid::new_v4().to_string(),
        domains: Vec::new(),
        title: "Report a problem".to_string(),
        description: "Tell us what is wrong".to_string(),
        fields: Vec::new(),
        is_enabled: true,
        require_sign_in: false,
        ip_allowlist: Vec::new(),
        target_type: "Incident".to_string(),
        target_settings: None,
        templates: None,
        success_message: None,
        enable_follow_ups: true,
        logo_file_id: None,
        logo_alt_text: None,
        favicon_file_id: None,
        branding_logo: None,
        branding_favicon: None,
        project_on_forms_plan: true,
    }
}

/// What a page shows, each by the method it is asked with.
fn page_reads(page: &str) -> Vec<(Method, String)> {
    let mut reads = vec![
        (Method::POST, format!("/api/status-page/uptime/{page}")),
        (Method::POST, format!("/api/status-page/resources/{page}")),
        (Method::GET, format!("/api/status-page/forms/{page}")),
    ];
    for part in [
        "overview",
        "summary",
        "incidents",
        "episodes",
        "announcements",
        "scheduled-maintenance-events",
    ] {
        for method in [Method::GET, Method::POST] {
            reads.push((method, format!("/api/status-page/{part}/{page}")));
        }
    }
    reads
}

#[tokio::test]
async fn a_pages_allow_list_decides_who_reads_every_part_of_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let project = id();
    let (limited, open) = (id(), id());
    let page = StatusPageRecord {
        ip_allowlist: vec!["10.0.0.0/8".to_string(), ALLOWED.to_string()],
        ..status_page(&limited, &project, true)
    };
    let domain = page.domains[0].full_domain.clone();
    platform.store.seed_status_page(page).await?;
    platform
        .store
        .seed_status_page(status_page(&open, &project, true))
        .await?;

    for (method, uri) in page_reads(&limited)
        .into_iter()
        .chain([(Method::GET, format!("/api/status-page/overview/{domain}"))])
    {
        let body = (method == Method::POST).then(|| b"{}".to_vec());
        let json = ("content-type", "application/json");
        let blocked = send(
            &platform.router,
            method.clone(),
            &uri,
            &[("x-forwarded-for", ELSEWHERE), json],
            body.clone(),
        )
        .await?;
        assert_eq!(blocked.status, StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(
            message(&blocked)?,
            format!("Your IP address {ELSEWHERE} is blocked from accessing this status page."),
            "{method} {uri}"
        );
        let unknown = send(
            &platform.router,
            method.clone(),
            &uri,
            &[json],
            body.clone(),
        )
        .await?;
        assert_eq!(
            message(&unknown)?,
            "Unable to verify IP address for status page access.",
            "{method} {uri}"
        );
        for address in [ALLOWED, "10.1.2.3"] {
            let read = send(
                &platform.router,
                method.clone(),
                &uri,
                &[("x-forwarded-for", address), json],
                body.clone(),
            )
            .await?;
            assert_eq!(
                read.status,
                StatusCode::OK,
                "{method} {uri} {}",
                read.text()?
            );
            // What only some addresses may read is kept by no cache they share.
            assert!(
                !read
                    .header("cache-control")
                    .unwrap_or_default()
                    .contains("public"),
                "{method} {uri}"
            );
        }
    }
    // A page with no list is read from anywhere, and kept for everyone.
    let uri = format!("/api/status-page/overview/{open}");
    let read = platform
        .get(&uri, &[("x-forwarded-for", ELSEWHERE)])
        .await?;
    assert_eq!(read.status, StatusCode::OK, "{}", read.text()?);
    assert!(read
        .header("cache-control")
        .unwrap_or_default()
        .contains("public"));
    Ok(())
}

/// What is kept of a page for its readers is shown to nobody else while it is kept: a private
/// page's to who is signed in now, and one with an allow list to the addresses on it (#17109).
#[tokio::test]
async fn what_is_kept_of_a_page_is_shown_only_to_who_may_read_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(100));
    let platform = composed(&pool, |state| {
        state.with_shared_status_page_reads(Arc::new(StatusPageGenerations::new(cache, None)))
    });
    let project = id();
    let (private, limited) = (id(), id());
    platform
        .store
        .seed_status_page(status_page(&private, &project, false))
        .await?;
    platform
        .store
        .seed_status_page(StatusPageRecord {
            ip_allowlist: vec![ALLOWED.to_string()],
            ..status_page(&limited, &project, true)
        })
        .await?;
    let read = |part: &str| format!("/api/status-page/{part}/{private}");
    let sign_in_to_view = "You do not have access to this status page. Please sign in to view it.";
    for email in ["first@example.com", "second@example.com"] {
        let cookie = platform
            .sign_in(&PAGE_READERS, &project, &private, email, json!({}))
            .await?;
        for part in ["overview", "summary"] {
            let signed_in = platform.get(&read(part), &[("cookie", &cookie)]).await?;
            assert_eq!(signed_in.status, StatusCode::OK, "{part}");
            let kept_nowhere = signed_in.header("cache-control").unwrap_or_default();
            assert!(kept_nowhere.contains("no-store"), "{part}: {kept_nowhere}");
            let signed_out = platform.get(&read(part), &[]).await?;
            assert_eq!(message(&signed_out)?, sign_in_to_view, "{part}");
        }
        sqlx::query(r#"UPDATE "StatusPagePrivateUserSession" SET "isRevoked" = true"#)
            .execute(&pool)
            .await?;
        for part in ["overview", "summary"] {
            let revoked = platform.get(&read(part), &[("cookie", &cookie)]).await?;
            assert_eq!(message(&revoked)?, sign_in_to_view, "{part}");
        }
    }
    for part in ["overview", "summary"] {
        let uri = format!("/api/status-page/{part}/{limited}");
        for (address, status) in [
            (ALLOWED, StatusCode::OK),
            (ELSEWHERE, StatusCode::FORBIDDEN),
            (ALLOWED, StatusCode::OK),
        ] {
            let answer = platform.get(&uri, &[("x-forwarded-for", address)]).await?;
            assert_eq!(answer.status, status, "{part} from {address}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_pages_of_a_blocked_project_read_as_pages_that_do_not_exist() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let project = id();
    let page = id();
    platform
        .store
        .seed_status_page(StatusPageRecord {
            sso_enabled: true,
            ..status_page(&page, &project, true)
        })
        .await?;
    platform
        .store
        .seed_status_page_badge(&page, Some("badge-token"))
        .await?;
    let mut uris = page_reads(&page);
    uris.extend([
        (Method::GET, format!("/api/status-page/seo/{page}")),
        (Method::GET, format!("/api/status-page/favicon/{page}")),
        (Method::POST, format!("/api/status-page/sso/{page}")),
    ]);
    let badge = format!("/api/status-page/badge/{page}?token=badge-token");
    assert_eq!(platform.get(&badge, &[]).await?.status, StatusCode::OK);
    for is_blocked in [false, true] {
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = $2 WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&project)?)
            .bind(is_blocked)
            .execute(&pool)
            .await?;
        for (method, uri) in &uris {
            let answer = send(
                &platform.router,
                method.clone(),
                uri,
                &[("content-type", "application/json")],
                (*method == Method::POST).then(|| b"{}".to_vec()),
            )
            .await?;
            if is_blocked {
                assert_eq!(answer.status, StatusCode::NOT_FOUND, "{method} {uri}");
                assert_eq!(message(&answer)?, "Status Page not found", "{method} {uri}");
            } else {
                assert_eq!(
                    answer.status,
                    StatusCode::OK,
                    "{method} {uri} {}",
                    answer.text()?
                );
            }
        }
    }
    assert_eq!(
        platform.get(&badge, &[]).await?.status,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

#[tokio::test]
async fn a_private_pages_forms_are_for_its_readers() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let project = id();
    let other_project = id();
    let (open_form, sign_in_form, office_form, foreign_form) = (id(), id(), id(), id());
    for record in [
        form(&open_form, &project),
        FormRecord {
            require_sign_in: true,
            ..form(&sign_in_form, &project)
        },
        FormRecord {
            ip_allowlist: vec![ALLOWED.to_string()],
            ..form(&office_form, &project)
        },
        form(&foreign_form, &other_project),
    ] {
        platform.store.seed_form(record).await?;
    }
    let (private, public) = (id(), id());
    for (page, is_public) in [(&private, false), (&public, true)] {
        platform
            .store
            .seed_status_page(StatusPageRecord {
                embedded_form_ids: vec![
                    open_form.clone(),
                    sign_in_form.clone(),
                    office_form.clone(),
                    foreign_form.clone(),
                ],
                ..status_page(page, &project, is_public)
            })
            .await?;
    }
    let reader = platform
        .sign_in(
            &PAGE_READERS,
            &project,
            &private,
            "Reader@acme.test",
            json!({}),
        )
        .await?;
    let listed = |answer: &HttpResponse| -> TestResult<Vec<String>> {
        let mut ids: Vec<String> = answer.json()?["forms"]
            .as_array()
            .ok_or("no forms")?
            .iter()
            .filter_map(|form| form["formId"].as_str().map(str::to_string))
            .collect();
        ids.sort();
        Ok(ids)
    };
    let sorted = |ids: &[&String]| {
        let mut ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
        ids.sort();
        ids
    };

    // Nobody who may not read the page learns of its forms, or sends one.
    let sign_in_to_view = "You do not have access to this status page. Please sign in to view it.";
    let list = format!("/api/status-page/forms/{private}");
    let one = format!("/api/status-page/forms/{private}/{open_form}");
    assert_eq!(message(&platform.get(&list, &[]).await?)?, sign_in_to_view);
    assert_eq!(message(&platform.get(&one, &[]).await?)?, sign_in_to_view);
    for route in [
        "submit",
        "follow-up",
        "follow-up/reply",
        "follow-up/people",
        "follow-up/stop",
    ] {
        let answer = platform
            .post(
                &format!("{one}/{route}"),
                &[],
                &json!({ "answers": {}, "email": "a@acme.test", "access": { "credential": "x" } }),
            )
            .await?;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{route}");
        assert_eq!(message(&answer)?, sign_in_to_view, "{route}");
    }

    // Its signed-in reader sees the project's forms, the one that asks for a sign-in
    // included, and the one for an office's address from there only.
    let as_reader = [("cookie", reader.as_str())];
    let answer = platform.get(&list, &as_reader).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    assert_eq!(listed(&answer)?, sorted(&[&open_form, &sign_in_form]));
    let body = answer.json()?;
    assert_eq!(body["signedInAs"], "reader@acme.test");
    assert_eq!(body["requests"], json!([]));
    assert_eq!(body["forms"][0]["name"], "Report a problem");
    let office = [("cookie", reader.as_str()), ("x-forwarded-for", ALLOWED)];
    assert_eq!(
        listed(&platform.get(&list, &office).await?)?,
        sorted(&[&open_form, &sign_in_form, &office_form])
    );
    for (form_id, headers, status) in [
        (&open_form, &as_reader[..], StatusCode::OK),
        (&sign_in_form, &as_reader[..], StatusCode::OK),
        (&office_form, &as_reader[..], StatusCode::FORBIDDEN),
        (&office_form, &office[..], StatusCode::OK),
        (&foreign_form, &as_reader[..], StatusCode::NOT_FOUND),
    ] {
        let uri = format!("/api/status-page/forms/{private}/{form_id}");
        let answer = platform.get(&uri, headers).await?;
        assert_eq!(answer.status, status, "{uri} {}", answer.text()?);
    }

    // On a public page a form that asks for a sign-in is not for a visitor, and its reader's
    // sign-in on another page is none here.
    let list = format!("/api/status-page/forms/{public}");
    for headers in [&[][..], &as_reader[..]] {
        let answer = platform.get(&list, headers).await?;
        assert_eq!(listed(&answer)?, sorted(&[&open_form]));
        assert!(answer.json()?.get("signedInAs").is_none());
        let uri = format!("/api/status-page/forms/{public}/{sign_in_form}");
        let refused = platform.get(&uri, headers).await?;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
        assert_eq!(message(&refused)?, "Sign in to open this form.");
    }
    Ok(())
}

/// A form that asks its visitors to sign in, on a private page, and somebody who reads both.
struct SignedInVisitor {
    platform: Platform,
    pool: PgPool,
    project: String,
    form: String,
    /// The two lists of their requests, each with the cookie that signs them in there: on the
    /// form's own page, and on the status page.
    lists: [(String, String); 2],
}

impl SignedInVisitor {
    const EMAIL: &'static str = "ann@acme.test";

    async fn new(pool: &PgPool) -> TestResult<Self> {
        let platform = platform(pool);
        let (project, form_id, page) = (id(), id(), id());
        let form = FormRecord {
            require_sign_in: true,
            ..form(&form_id, &project)
        };
        let own_page = format!("/api/form/public/{}/follow-up/mine", form.share_key);
        platform.store.seed_form(form).await?;
        let status_page = StatusPageRecord {
            embedded_form_ids: vec![form_id.clone()],
            ..status_page(&page, &project, false)
        };
        platform.store.seed_status_page(status_page).await?;
        let of_form = platform
            .sign_in(&FORM_READERS, &project, &form_id, Self::EMAIL, json!({}))
            .await?;
        let of_page = platform
            .sign_in(&PAGE_READERS, &project, &page, Self::EMAIL, json!({}))
            .await?;
        Ok(Self {
            platform,
            pool: pool.clone(),
            project,
            form: form_id,
            lists: [
                (own_page, of_form),
                (format!("/api/status-page/forms/{page}"), of_page),
            ],
        })
    }

    /// A request sent `days` ago that the visitor follows, with a message a day later.
    async fn follow_request(&self, title: &str, days: i64) -> TestResult<Value> {
        let sent = Utc::now().trunc_subsecs(3) - Duration::days(days);
        let answered = sent + Duration::days(1);
        let request = id();
        for (table, own, at) in [
            (
                "FormSubmission",
                json!({ "_id": request, "title": title }),
                sent,
            ),
            (
                "FormSubmissionFollower",
                json!({ "formSubmissionId": request, "email": Self::EMAIL, "isSubmitter": true }),
                sent,
            ),
            (
                "FormSubmissionMessage",
                json!({ "formSubmissionId": request, "author": "Staff", "message": "We look at it" }),
                answered,
            ),
        ] {
            let mut row = own;
            row["projectId"] = json!(self.project);
            row["formId"] = json!(self.form);
            row["createdAt"] = json!(at.to_rfc3339());
            self.platform.store.seed_row(table, row).await?;
        }
        Ok(json!({
            "submissionId": request,
            "title": title,
            "submittedAt": sent.to_rfc3339(),
            "lastActivityAt": answered.to_rfc3339(),
            "state": null,
            "isFollowing": true,
        }))
    }

    /// `count` requests of others, one a minute until now, each followed by who sent it.
    async fn others_send(&self, count: i32) -> TestResult {
        sqlx::query(
            r#"WITH sent AS (
                   INSERT INTO "FormSubmission" ("projectId", "formId", "title", "version", "createdAt")
                   SELECT $1::uuid, $2::uuid, 'Of somebody else ' || n, 1, now() - n * interval '1 minute'
                   FROM generate_series(1, $3) n
                   RETURNING "_id"
               )
               INSERT INTO "FormSubmissionFollower"
                   ("projectId", "formId", "formSubmissionId", "email", "isSubmitter", "version")
               SELECT $1::uuid, $2::uuid, "_id", "_id"::text || '@acme.test', TRUE, 1 FROM sent"#,
        )
        .bind(&self.project)
        .bind(&self.form)
        .bind(count)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The requests one of the lists shows, without what tells on the status page which form each
    /// was sent through.
    async fn listed(&self, list: &(String, String)) -> TestResult<Vec<Value>> {
        Ok(self.listed_and_more(list).await?.0)
    }

    /// What [`Self::listed`] tells, and whether the list says that it leaves older ones out.
    async fn listed_and_more(
        &self,
        (uri, cookie): &(String, String),
    ) -> TestResult<(Vec<Value>, bool)> {
        let headers = [
            ("cookie", cookie.as_str()),
            ("origin", "https://oneuptime.com"),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ];
        let answer = self.platform.get(uri, &headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri}: {}", answer.text()?);
        let mut answer = answer.json()?;
        let leaves_out = answer.get("hasOlderRequests") == Some(&json!(true));
        let mut requests: Vec<Value> = serde_json::from_value(answer["requests"].take())?;
        for request in requests.iter_mut().filter_map(Value::as_object_mut) {
            request.remove("formId");
            request.remove("formName");
        }
        Ok((requests, leaves_out))
    }
}

/// #17636: a form takes hundreds of requests, and who follows an old one of them finds it in their
/// list, which costs no more to read for all the others.
#[tokio::test]
async fn somebody_finds_an_old_request_they_follow_below_hundreds_of_others() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let visitor = SignedInVisitor::new(&pool).await?;
    let old = visitor
        .follow_request("The badge reader is broken", 400)
        .await?;
    let newer = visitor.follow_request("The lift is stuck", 300).await?;
    let mut costs = Vec::new();
    let (statements, _told) = Statements::listen();
    for list in &visitor.lists {
        visitor.listed(list).await?;
        statements.since("");
        assert_eq!(visitor.listed(list).await?, [newer.clone(), old.clone()]);
        costs.push(statements.since("").0);
    }
    visitor.others_send(250).await?;
    for (list, cost) in visitor.lists.iter().zip(costs) {
        statements.since("");
        let both = (vec![newer.clone(), old.clone()], false);
        assert_eq!(visitor.listed_and_more(list).await?, both);
        assert_eq!(statements.since("").0, cost, "{}", list.0);
    }
    Ok(())
}

/// A list holds a hundred requests. One that leaves older ones out says so (#19660).
#[tokio::test]
async fn a_list_that_leaves_older_requests_out_says_so() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let visitor = SignedInVisitor::new(&pool).await?;
    let oldest = visitor.follow_request("The first of all", 400).await?;
    for n in 1..=100 {
        let newest = visitor
            .follow_request(&format!("Number {n}"), 100 - n)
            .await?;
        let is_left_out = n == 100;
        if n < 99 {
            continue;
        }
        for list in &visitor.lists {
            let (listed, leaves_out) = visitor.listed_and_more(list).await?;
            assert_eq!((listed.len(), leaves_out), (100, is_left_out), "{}", list.0);
            assert_eq!(listed.contains(&oldest), !is_left_out);
            assert!(listed.contains(&newest));
        }
    }
    // One that is gone is not one that is left out.
    sqlx::query(r#"UPDATE "FormSubmission" SET "deletedAt" = now() WHERE "title" = 'Number 7'"#)
        .execute(&pool)
        .await?;
    for list in &visitor.lists {
        let (listed, leaves_out) = visitor.listed_and_more(list).await?;
        assert_eq!((listed.len(), leaves_out), (100, false), "{}", list.0);
        assert!(listed.contains(&oldest));
    }
    Ok(())
}

/// A form that shows its signed-in visitors everybody's requests shows a hundred: what the visitor
/// follows, however old, then the newest. It says which of them the visitor follows.
#[tokio::test]
async fn a_form_that_shows_everybodys_requests_shows_the_visitors_own_and_the_newest() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let visitor = SignedInVisitor::new(&pool).await?;
    sqlx::query(r#"UPDATE "Form" SET "allowSignedInVisitorsToSeeAllRequests" = TRUE"#)
        .execute(&pool)
        .await?;
    let old = visitor
        .follow_request("The badge reader is broken", 400)
        .await?;
    for list in &visitor.lists {
        let alone = (vec![old.clone()], false);
        assert_eq!(visitor.listed_and_more(list).await?, alone);
    }
    visitor.others_send(250).await?;
    let followed = visitor.follow_request("The lift is stuck", 0).await?;
    for list in &visitor.lists {
        let (listed, leaves_out) = visitor.listed_and_more(list).await?;
        assert_eq!((listed.len(), leaves_out), (100, true), "{}", list.0);
        // It was written to last: its message is of tomorrow.
        assert_eq!(listed[0], followed);
        assert_eq!(listed[99], old);
        for (at, request) in listed[1..99].iter().enumerate() {
            let title = format!("Of somebody else {}", at + 1);
            assert_eq!(request["title"], title);
            assert_eq!(request["isFollowing"], json!(false));
            assert_eq!(request["lastActivityAt"], request["submittedAt"]);
        }
    }
    Ok(())
}

/// #19512: a private page's reader is signed in for every form it shows, also for one that asks
/// nobody to sign in: what their list shows opens, and they can stop following it.
#[tokio::test]
async fn a_pages_reader_opens_their_requests_on_a_form_that_asks_for_no_sign_in() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let visitor = SignedInVisitor::new(&pool).await?;
    sqlx::query(r#"UPDATE "Form" SET "requireSignIn" = FALSE"#)
        .execute(&pool)
        .await?;
    let request = visitor.follow_request("The lift is stuck", 2).await?;
    let of_page = &visitor.lists[1];
    let page = of_page.0.rsplit('/').next().ok_or("no page")?;
    let uri = format!("{}/{}/follow-up", of_page.0, visitor.form);
    let platform = &visitor.platform;
    let ben = platform
        .sign_in(
            &PAGE_READERS,
            &visitor.project,
            page,
            "ben@acme.test",
            json!({}),
        )
        .await?;
    let as_ann = [("cookie", of_page.1.as_str())];
    let as_ben = [("cookie", ben.as_str())];
    let by_id = json!({ "access": { "submissionId": request["submissionId"] } });

    let opened = platform.post(&uri, &as_ann, &by_id).await?;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.text()?);
    let shown = opened.json()?;
    assert_eq!(shown["title"], "The lift is stuck");
    assert_eq!(shown["signedInAs"], SignedInVisitor::EMAIL);
    assert_eq!(shown["you"]["email"], SignedInVisitor::EMAIL);
    assert_eq!(shown["isFollowing"], json!(true));

    // It is Ann's: another reader of the page finds nothing, until the form shows everybody's.
    let refused = platform.post(&uri, &as_ben, &by_id).await?;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);
    sqlx::query(r#"UPDATE "Form" SET "allowSignedInVisitorsToSeeAllRequests" = TRUE"#)
        .execute(&pool)
        .await?;
    let shared = platform.post(&uri, &as_ben, &by_id).await?;
    assert_eq!(shared.status, StatusCode::OK, "{}", shared.text()?);
    assert_eq!(shared.json()?["isFollowing"], json!(false));

    // An id opens nothing for somebody who is not signed in, and a link is asked for itself.
    let nobody = platform.post(&uri, &[], &by_id).await?;
    assert_eq!(nobody.status, StatusCode::UNAUTHORIZED);
    let wrong_link = json!({ "access": {
        "submissionId": request["submissionId"],
        "credential": format!("{}-{}", id(), "0".repeat(64)),
    } });
    let refused = platform.post(&uri, &as_ann, &wrong_link).await?;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);

    let stopped = platform
        .post(&format!("{uri}/stop"), &as_ann, &by_id)
        .await?;
    assert_eq!(stopped.status, StatusCode::OK, "{}", stopped.text()?);
    let listed = visitor.listed(of_page).await?;
    assert_eq!(listed[0]["isFollowing"], json!(false));
    Ok(())
}

/// A form that takes no more submissions keeps the requests it took (#20896): who is signed in
/// finds theirs in both lists and opens them, and the status page offers no form to send.
#[tokio::test]
async fn a_form_turned_off_keeps_the_requests_of_who_signs_in() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let visitor = SignedInVisitor::new(&pool).await?;
    let platform = &visitor.platform;
    let request = visitor.follow_request("The lift is stuck", 2).await?;
    let by_id = json!({ "access": { "submissionId": request["submissionId"] } });
    let [(mine, of_form), (of_page, _)] = &visitor.lists;
    let form = mine.strip_suffix("/follow-up/mine").ok_or("no form")?;
    let state = format!("{form}/sign-in-state");
    let on_page = format!("{of_page}/{}", visitor.form);
    let headers = |cookie: &str| {
        [
            ("cookie", cookie.to_string()),
            ("origin", "https://oneuptime.com".to_string()),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE.to_string()),
        ]
    };
    let get = async |uri: &str, cookie: &str| {
        let headers = headers(cookie);
        let headers = headers
            .each_ref()
            .map(|(name, value)| (*name, value.as_str()));
        platform.get(uri, &headers).await
    };

    sqlx::query(r#"UPDATE "Form" SET "isEnabled" = FALSE"#)
        .execute(&pool)
        .await?;
    let told = get(&state, of_form).await?.json()?;
    assert_eq!(told["signedInAs"], SignedInVisitor::EMAIL);
    assert_eq!(told["isAcceptingSubmissions"], json!(false));
    let told = get(&state, "").await?.json()?;
    assert_eq!(told["requireSignIn"], json!(true));
    assert_eq!(told["isSignedIn"], json!(false));
    for (list, one) in visitor.lists.iter().zip([form, on_page.as_str()]) {
        assert_eq!(
            visitor.listed(list).await?,
            std::slice::from_ref(&request),
            "{}",
            list.0
        );
        let closed = get(one, &list.1).await?;
        assert_eq!(closed.status, StatusCode::NOT_FOUND, "{one}");
        let headers = headers(&list.1);
        let headers = headers
            .each_ref()
            .map(|(name, value)| (*name, value.as_str()));
        let opened = platform
            .post(&format!("{one}/follow-up"), &headers, &by_id)
            .await?;
        assert_eq!(opened.status, StatusCode::OK, "{one}: {}", opened.text()?);
        assert_eq!(opened.json()?["title"], "The lift is stuck", "{one}");
    }
    let nobody = get(mine, "").await?;
    assert_eq!(nobody.status, StatusCode::UNAUTHORIZED);
    let shown = get(of_page, &visitor.lists[1].1).await?.json()?;
    assert_eq!(shown["forms"], json!([]));
    assert_eq!(shown["requests"][0]["formName"], "Report a problem");

    // Without follow-ups, the lists are as empty as if there were no form.
    sqlx::query(r#"UPDATE "Form" SET "enableFollowUps" = FALSE"#)
        .execute(&pool)
        .await?;
    let closed = get(mine, of_form).await?;
    assert_eq!(closed.status, StatusCode::NOT_FOUND);
    assert_eq!(visitor.listed(&visitor.lists[1]).await?, [] as [Value; 0]);
    Ok(())
}

#[tokio::test]
async fn requests_to_a_pages_form_are_counted_under_the_form() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let project = id();
    let (form_id, page) = (id(), id());
    platform.store.seed_form(form(&form_id, &project)).await?;
    platform
        .store
        .seed_status_page(StatusPageRecord {
            embedded_form_ids: vec![form_id.clone()],
            ..status_page(&page, &project, true)
        })
        .await?;
    let uri = format!("/api/status-page/forms/{page}/{form_id}/submit");
    let from = [("x-forwarded-for", ELSEWHERE)];
    let mut refused = None;
    for _ in 0..200 {
        let answer = platform.post(&uri, &from, &json!({})).await?;
        if answer.status == StatusCode::TOO_MANY_REQUESTS {
            refused = Some(answer);
            break;
        }
    }
    let refused = refused.ok_or("every submission was let through")?;
    assert!(refused.header("retry-after").is_some());
    // Text that is not JSON is refused before anything is read.
    let text = send(
        &platform.router,
        Method::POST,
        &uri,
        &[("x-forwarded-for", ALLOWED), ("content-type", "text/plain")],
        Some(b"{}".to_vec()),
    )
    .await?;
    assert_eq!(text.status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// What a page's visitor asks of its forms: for all of them, and everything there is to ask of one.
fn page_form_requests(page: &str, form: &str) -> Vec<(Method, String)> {
    let forms = format!("/api/status-page/forms/{page}");
    let one = format!("{forms}/{form}");
    let mut requests = vec![(Method::GET, forms), (Method::GET, one.clone())];
    for part in [
        "submit",
        "follow-up",
        "follow-up/reply",
        "follow-up/people",
        "follow-up/stop",
    ] {
        requests.push((Method::POST, format!("{one}/{part}")));
    }
    requests
}

/// A form shown on a status page answers that page's own script and no other website's, as on
/// the form's own link, and refuses the others before a rate limit counts them.
#[tokio::test]
async fn a_pages_forms_answer_no_other_website() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let (project, form_id, page) = (id(), id(), id());
    platform.store.seed_form(form(&form_id, &project)).await?;
    platform
        .store
        .seed_status_page(StatusPageRecord {
            embedded_form_ids: vec![form_id.clone()],
            ..status_page(&page, &project, true)
        })
        .await?;
    let own = ("host", "status.acme.test");
    let ask = async |method: &Method, uri: &str, from: &str, headers: &[(&str, &str)]| {
        let mut sent = headers.to_vec();
        sent.extend([
            ("content-type", "application/json"),
            ("x-forwarded-for", from),
        ]);
        let body = (*method == Method::POST).then(|| b"{}".to_vec());
        send(&platform.router, method.clone(), uri, &sent, body).await
    };
    // One visitor after another, so that the form takes each of their requests.
    let mut visitors = (1..=254).map(|visitor| format!("192.0.2.{visitor}"));
    for (method, uri) in page_form_requests(&page, &form_id) {
        for foreign in [
            ("origin", "https://elsewhere.test"),
            ("origin", "null"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "same-site"),
        ] {
            let refused = ask(&method, &uri, ELSEWHERE, &[own, foreign]).await?;
            assert_eq!(
                (refused.status, message(&refused)?.as_str()),
                (
                    StatusCode::FORBIDDEN,
                    "This form can only be used from its own page."
                ),
                "{method} {uri} {foreign:?}"
            );
        }
        // The page on a domain of its own, and its preview at the installation's address, also
        // behind a proxy that names the server and not the address; and who is no browser.
        for from_the_page in [
            &[
                own,
                ("origin", "https://status.acme.test"),
                ("sec-fetch-site", "same-origin"),
            ][..],
            &[
                ("host", "oneuptime.com"),
                ("origin", "https://oneuptime.com"),
            ][..],
            &[("host", "app"), ("origin", "https://oneuptime.com")][..],
            &[own][..],
            &[][..],
        ] {
            let visitor = visitors.next().ok_or("no visitor is left")?;
            let answer = ask(&method, &uri, &visitor, from_the_page).await?;
            let refused = [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS];
            assert!(
                !refused.contains(&answer.status),
                "{method} {uri} {from_the_page:?}: {} {}",
                answer.status,
                answer.text()?
            );
            assert!(
                method == Method::POST || answer.status == StatusCode::OK,
                "{uri} {from_the_page:?}: {}",
                answer.text()?
            );
        }
    }
    let submit = format!("/api/status-page/forms/{page}/{form_id}/submit");
    for _ in 0..200 {
        let refused = ask(
            &Method::POST,
            &submit,
            ELSEWHERE,
            &[own, ("sec-fetch-site", "cross-site")],
        )
        .await?;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);
    }
    let counted = ask(&Method::POST, &submit, ELSEWHERE, &[own]).await?;
    assert_ne!(counted.status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

/// Another status page is another website too. Opened on its own domain by somebody in the one
/// network that Acme's page is for, its script reads none of that page's forms, and sends none, nor
/// does it read one by the form's own link. Each page that a form is on still shows it on its own
/// domain, and in its preview at the installation's address.
#[tokio::test]
async fn a_pages_forms_answer_no_other_status_page() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let (acme, form_id) = (id(), id());
    let on_its_pages = form(&form_id, &acme);
    let link = format!("/api/form/public/{}", on_its_pages.share_key);
    platform.store.seed_form(on_its_pages).await?;
    // A page of `project` for one network, with `forms`: the domain that it is on.
    let put_up = async |page: &str, project: &str, forms: &[&str]| -> TestResult<String> {
        let page = StatusPageRecord {
            embedded_form_ids: forms.iter().map(ToString::to_string).collect(),
            ip_allowlist: vec!["192.0.2.0/24".to_string()],
            ..status_page(page, project, true)
        };
        let domain = page.domains[0].full_domain.clone();
        platform.store.seed_status_page(page).await?;
        Ok(domain)
    };
    let (page, second_page, rivals_page) = (id(), id(), id());
    let own = put_up(&page, &acme, &[&form_id]).await?;
    let seconds = put_up(&second_page, &acme, &[&form_id]).await?;
    let rivals = put_up(&rivals_page, &id(), &[]).await?;
    let shown_there = platform.store.find_status_page(&rivals).await?;
    assert_eq!(shown_there.map(|page| page.id), Some(rivals_page));
    // A page shows at no address of the installation's, also where somebody gave it that one.
    let mut at_our_address = status_page(&id(), &id(), true);
    at_our_address.domains[0].full_domain = "oneuptime.com".to_string();
    platform.store.seed_status_page(at_our_address).await?;
    assert!(platform
        .store
        .find_status_page("oneuptime.com")
        .await?
        .is_some());

    // As a browser asks on a website at `host`, for one visitor of that network after another, so
    // that the form takes each of their requests. An old browser does not say who asks in a GET.
    let mut visitors = (1..=254).map(|visitor| format!("192.0.2.{visitor}"));
    let mut ask = async |method: &Method, uri: &str, host: &str, is_old: bool| {
        let visitor = visitors.next().ok_or("no visitor is left")?;
        let origin = format!("https://{host}");
        let mut sent = vec![
            ("host", host),
            ("content-type", "application/json"),
            ("x-forwarded-for", visitor.as_str()),
            ("x-oneuptime-form", "1"),
        ];
        if !is_old {
            sent.push(("sec-fetch-site", "same-origin"));
        }
        let mut answers = None;
        if *method == Method::POST {
            sent.push(("origin", origin.as_str()));
            answers = Some(br#"{"data":{"answers":{}}}"#.to_vec());
        }
        send(&platform.router, method.clone(), uri, &sent, answers).await
    };
    let written_otherwise = format!("{rivals}.:8443");
    let by_its_link = ["", "/sign-in-state", "/follow-up/mine"];
    let by_its_link = by_its_link.map(|part| (Method::GET, format!("{link}{part}")));
    let on_the_page = page_form_requests(&page, &form_id);
    for (method, uri) in on_the_page.into_iter().chain(by_its_link) {
        for (host, is_old) in [
            (&rivals, false),
            (&rivals, true),
            (&written_otherwise, false),
        ] {
            let refused = ask(&method, &uri, host, is_old).await?;
            assert_eq!(
                (refused.status, message(&refused)?.as_str()),
                (
                    StatusCode::FORBIDDEN,
                    "This form can only be used from its own page."
                ),
                "{method} {uri} on {host}"
            );
        }
    }
    for (page, host) in [
        (&page, own.as_str()),
        (&second_page, seconds.as_str()),
        (&page, "oneuptime.com"),
        (&second_page, "oneuptime.com"),
    ] {
        for (method, uri) in page_form_requests(page, &form_id) {
            let answer = ask(&method, &uri, host, false).await?;
            let refused = [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS];
            assert!(
                !refused.contains(&answer.status)
                    && (method == Method::POST || answer.status == StatusCode::OK),
                "{method} {uri} on {host}: {} {}",
                answer.status,
                answer.text()?
            );
        }
    }
    let by_its_link = ask(&Method::GET, &link, "oneuptime.com", false).await?;
    assert_eq!(
        by_its_link.status,
        StatusCode::OK,
        "{}",
        by_its_link.text()?
    );
    Ok(())
}

/// A dashboard whose name and description nobody should learn who may not view it.
async fn seed_dashboard(platform: &Platform, project: &str, changes: Value) -> TestResult<String> {
    let dashboard = id();
    let mut row = Map::from_iter([
        ("_id".to_string(), json!(dashboard)),
        ("projectId".to_string(), json!(project)),
        ("name".to_string(), json!("Revenue")),
        (
            "description".to_string(),
            json!("What we earn, by customer"),
        ),
        ("dashboardViewConfig".to_string(), json!({})),
        ("isPublicDashboard".to_string(), json!(true)),
        ("enableMasterPassword".to_string(), json!(false)),
        ("isArchived".to_string(), json!(false)),
        ("requireSignIn".to_string(), json!(false)),
        ("requireSsoForLogin".to_string(), json!(false)),
        ("createdAt".to_string(), json!(Utc::now().to_rfc3339())),
        ("updatedAt".to_string(), json!(Utc::now().to_rfc3339())),
    ]);
    if let Value::Object(changes) = changes {
        row.extend(changes);
    }
    platform
        .store
        .seed_row("Dashboard", Value::Object(row))
        .await?;
    Ok(dashboard)
}

/// What the routes that send a dashboard's content answer.
async fn dashboard_reads(
    platform: &Platform,
    dashboard: &str,
    headers: &[(&str, &str)],
) -> TestResult<Vec<(String, StatusCode, String)>> {
    let mut answers = Vec::new();
    for (method, route) in [
        (Method::GET, "overview"),
        (Method::POST, "overview"),
        (Method::POST, "view-config"),
        (Method::POST, "metric-types"),
        (Method::POST, "resource-list/slo"),
        (Method::POST, "attribute-values"),
        (Method::POST, "metrics-aggregate"),
        (Method::POST, "slo-history-aggregate"),
        (Method::POST, "promql-query"),
    ] {
        let uri = match route.split_once('/') {
            Some((route, kind)) => format!("/api/dashboard/{route}/{dashboard}/{kind}"),
            None => format!("/api/dashboard/{route}/{dashboard}"),
        };
        let mut sent = headers.to_vec();
        sent.push(("content-type", "application/json"));
        let body = (method == Method::POST).then(|| b"{}".to_vec());
        let answer = send(&platform.router, method, &uri, &sent, body).await?;
        answers.push((uri, answer.status, message(&answer)?));
    }
    Ok(answers)
}

#[tokio::test]
async fn a_dashboards_public_link_answers_only_whom_its_sharing_lets_in() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let project = id();
    let unshared =
        seed_dashboard(&platform, &project, json!({ "isPublicDashboard": false })).await?;
    let archived = seed_dashboard(&platform, &project, json!({ "isArchived": true })).await?;
    let shared = seed_dashboard(&platform, &project, json!({})).await?;
    let office = seed_dashboard(
        &platform,
        &project,
        json!({ "ipWhitelist": format!("{ALLOWED}\n") }),
    )
    .await?;
    let readers = seed_dashboard(&platform, &project, json!({ "requireSignIn": true })).await?;
    let locked =
        seed_dashboard(&platform, &project, json!({ "enableMasterPassword": true })).await?;
    let owner_id = id();
    let owner = user_headers(&owner_id, &project);
    let nobody = id();

    // One that is not shared, archived, of a blocked project or not there reads the same, to
    // its project's owner too.
    let blocked_project = id();
    let blocked = seed_dashboard(&platform, &blocked_project, json!({})).await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&blocked_project)?)
        .execute(&pool)
        .await?;
    for dashboard in [&unshared, &archived, &blocked, &nobody] {
        for headers in [&[][..], &owner[..]] {
            for (uri, status, says) in dashboard_reads(&platform, dashboard, headers).await? {
                assert_eq!(
                    (status, says.as_str()),
                    (StatusCode::UNAUTHORIZED, "This dashboard is not available."),
                    "{uri}"
                );
            }
            let metadata = platform
                .post(
                    &format!("/api/dashboard/metadata/{dashboard}"),
                    headers,
                    &json!({}),
                )
                .await?;
            assert_eq!(metadata.status, StatusCode::NOT_FOUND);
            assert_eq!(message(&metadata)?, "Dashboard not found");
            let seo = platform
                .get(&format!("/api/dashboard/seo/{dashboard}"), headers)
                .await?;
            assert_eq!(seo.status, StatusCode::NOT_FOUND);
        }
    }
    for (uri, status, says) in dashboard_reads(&platform, &shared, &[]).await? {
        assert!(
            !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "{uri} {says}"
        );
    }

    // An IP allow list: its addresses, and what the page's head says to everyone is nothing
    // of the dashboard.
    for (uri, status, says) in
        dashboard_reads(&platform, &office, &[("x-forwarded-for", ELSEWHERE)]).await?
    {
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(
            says,
            format!("Your IP address {ELSEWHERE} is blocked from accessing this dashboard."),
            "{uri}"
        );
    }
    let inside = platform
        .get(
            &format!("/api/dashboard/overview/{office}"),
            &[("x-forwarded-for", ALLOWED)],
        )
        .await?;
    assert_eq!(inside.status, StatusCode::OK, "{}", inside.text()?);
    for headers in [
        &[("x-forwarded-for", ELSEWHERE)][..],
        &[("x-forwarded-for", ALLOWED)][..],
    ] {
        let seo = platform
            .get(&format!("/api/dashboard/seo/{office}"), headers)
            .await?
            .json()?;
        assert_eq!(seo["title"], "Dashboard");
        assert_eq!(seo["description"], "View dashboard metrics and insights.");
    }

    // Behind a sign-in or a password the page's head has its title, and no description.
    for (dashboard, says) in [
        (&readers, "Sign in to view this dashboard."),
        (&locked, "Master password required"),
    ] {
        for (uri, status, said) in dashboard_reads(&platform, dashboard, &owner).await? {
            assert_eq!(
                (status, said.as_str()),
                (StatusCode::UNAUTHORIZED, says),
                "{uri}"
            );
        }
        let seo = platform
            .get(&format!("/api/dashboard/seo/{dashboard}"), &owner)
            .await?
            .json()?;
        assert_eq!(seo["title"], "Revenue");
        assert_eq!(seo["description"], "View dashboard metrics and insights.");
    }
    // A password was asked for and never set: no password opens it.
    let unlocked = platform
        .post(
            &format!("/api/dashboard/master-password/{locked}"),
            &[],
            &json!({ "password": "anything" }),
        )
        .await?;
    assert_eq!(
        message(&unlocked)?,
        "Master password has not been configured for this dashboard."
    );
    Ok(())
}

/// An allow list of blank lines names no address, so it lets nobody in, as the Dashboard says
/// of one: a list is in force as soon as it holds anything. Cleared, it lets everybody in.
#[tokio::test]
async fn an_allow_list_of_blank_lines_lets_nobody_in() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let (project, page) = (id(), id());
    platform
        .store
        .seed_status_page(status_page(&page, &project, true))
        .await?;
    let dashboard = seed_dashboard(&platform, &project, json!({})).await?;
    let from = [("x-forwarded-for", ALLOWED)];
    for (stored, is_in_force) in [
        (Some("\n"), true),
        (Some(" \r\n\t\n"), true),
        (Some(""), false),
        (None, false),
    ] {
        for (table, row) in [("StatusPage", &page), ("Dashboard", &dashboard)] {
            let sql = format!(r#"UPDATE "{table}" SET "ipWhitelist" = $2 WHERE "_id" = $1::uuid"#);
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(row)
                .bind(stored)
                .execute(&pool)
                .await?;
        }
        for (method, uri) in page_reads(&page) {
            let body = (method == Method::POST).then(|| b"{}".to_vec());
            let sent = [from[0], ("content-type", "application/json")];
            let answer = send(&platform.router, method.clone(), &uri, &sent, body).await?;
            let refused = (answer.status, message(&answer)?);
            let blocked =
                format!("Your IP address {ALLOWED} is blocked from accessing this status page.");
            assert_eq!(
                refused == (StatusCode::FORBIDDEN, blocked),
                is_in_force,
                "{stored:?} {method} {uri}: {refused:?}"
            );
            assert!(
                is_in_force || refused.0 == StatusCode::OK,
                "{uri}: {refused:?}"
            );
        }
        for (uri, status, says) in dashboard_reads(&platform, &dashboard, &from).await? {
            let blocked =
                format!("Your IP address {ALLOWED} is blocked from accessing this dashboard.");
            assert_eq!(
                (status, says.as_str()) == (StatusCode::FORBIDDEN, blocked.as_str()),
                is_in_force,
                "{stored:?} {uri}: {status} {says}"
            );
        }
        // Nor is the page's head kept for everyone where the page is not.
        for part in ["seo", "master-page"] {
            let uri = format!("/api/status-page/{part}/{page}");
            let head = platform.get(&uri, &from).await?;
            let kept = head.header("cache-control").unwrap_or_default();
            assert_eq!(
                kept.contains("public"),
                !is_in_force,
                "{stored:?} {uri}: {kept}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_dashboards_reader_is_signed_in_while_their_sign_in_counts() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let project = id();
    let dashboard = seed_dashboard(&platform, &project, json!({ "requireSignIn": true })).await?;
    let provider = id();
    platform
        .store
        .seed_row(
            "DashboardSSO",
            json!({
                "_id": provider,
                "projectId": project,
                "dashboardId": dashboard,
                "name": "Okta",
                "description": "",
                "signatureMethod": "RSA-SHA256",
                "digestMethod": "SHA256",
                "signOnURL": "https://idp.example.test/sso",
                "issuerURL": "https://idp.example.test",
                "publicCertificate": "",
                "isEnabled": true,
                "isTested": true,
                "createdAt": Utc::now().to_rfc3339(),
                "updatedAt": Utc::now().to_rfc3339(),
            }),
        )
        .await?;
    let by_password = platform
        .sign_in(
            &DASHBOARD_READERS,
            &project,
            &dashboard,
            "pat@acme.test",
            json!({}),
        )
        .await?;
    let by_sso = platform
        .sign_in(
            &DASHBOARD_READERS,
            &project,
            &dashboard,
            "sam@acme.test",
            json!({ "dashboardSsoId": provider }),
        )
        .await?;
    let by_code = platform
        .sign_in(
            &DASHBOARD_READERS,
            &project,
            &dashboard,
            "kim@acme.test",
            json!({ "additionalInfo": { "oneuptimePrivateUserSessionPurpose": "login-code" } }),
        )
        .await?;
    let uri = format!("/api/dashboard/overview/{dashboard}");
    let is_let_in = |cookie: String| {
        let (platform, uri) = (&platform, &uri);
        async move {
            let answer = platform.get(uri, &[("cookie", cookie.as_str())]).await?;
            Ok::<bool, Box<dyn std::error::Error + Send + Sync>>(answer.status == StatusCode::OK)
        }
    };
    assert!(is_let_in(by_password.clone()).await?);
    assert!(is_let_in(by_sso.clone()).await?);
    // A code that was not exchanged for a session signs nobody in.
    assert!(!is_let_in(by_code).await?);

    // Single sign-on required: a password's session counts no more.
    let dashboard_id = Uuid::parse_str(&dashboard)?;
    sqlx::query(r#"UPDATE "Dashboard" SET "requireSsoForLogin" = true WHERE "_id" = $1"#)
        .bind(dashboard_id)
        .execute(&pool)
        .await?;
    assert!(!is_let_in(by_password).await?);
    assert!(is_let_in(by_sso.clone()).await?);
    let signed_in = platform
        .post(
            &format!("/api/dashboard/metadata/{dashboard}"),
            &[("cookie", by_sso.as_str())],
            &json!({}),
        )
        .await?
        .json()?;
    assert_eq!(signed_in["signedInAs"], "sam@acme.test");
    // And a provider that is turned off ends the sign-ins it vouched for.
    sqlx::query(r#"UPDATE "DashboardSSO" SET "isEnabled" = false WHERE "dashboardId" = $1"#)
        .bind(dashboard_id)
        .execute(&pool)
        .await?;
    assert!(!is_let_in(by_sso).await?);
    Ok(())
}

/// An incident of `project` somebody reported through a form.
async fn seed_reported_incident(
    platform: &Platform,
    project: &str,
    changes: Value,
) -> TestResult<String> {
    let (state, severity, incident, form_id) = (id(), id(), id(), id());
    let now = Utc::now().to_rfc3339();
    platform.store.seed_form(form(&form_id, project)).await?;
    for (table, row) in [
        (
            "IncidentState",
            json!({ "_id": state, "projectId": project, "name": "Created", "color": "#ef4444",
                    "order": 1, "isCreatedState": true, "isAcknowledgedState": false,
                    "isResolvedState": false }),
        ),
        (
            "IncidentSeverity",
            json!({ "_id": severity, "projectId": project, "name": "Critical", "color": "#dc2626",
                    "order": 1 }),
        ),
    ] {
        platform.store.seed_row(table, row).await?;
    }
    let mut row = Map::from_iter([
        ("_id".to_string(), json!(incident)),
        ("projectId".to_string(), json!(project)),
        ("title".to_string(), json!("Database down")),
        ("currentIncidentStateId".to_string(), json!(state)),
        ("incidentSeverityId".to_string(), json!(severity)),
        (
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".to_string(),
            json!(false),
        ),
        (
            "isOwnerNotifiedOfResourceCreation".to_string(),
            json!(false),
        ),
        ("isCreatedAutomatically".to_string(), json!(false)),
        (
            "subscriberNotificationStatusOnIncidentCreated".to_string(),
            json!("Pending"),
        ),
        ("declaredAt".to_string(), json!(now)),
        ("showPostmortemOnStatusPage".to_string(), json!(false)),
        (
            "subscriberNotificationStatusOnPostmortemPublished".to_string(),
            json!("Pending"),
        ),
        (
            "notifySubscribersOnPostmortemPublished".to_string(),
            json!(false),
        ),
        ("isScopedToStatusPages".to_string(), json!(false)),
        ("pauseMonitoring".to_string(), json!(false)),
        ("linkedAlertCount".to_string(), json!(0)),
        ("createdAt".to_string(), json!(now)),
        ("updatedAt".to_string(), json!(now)),
    ]);
    if let Value::Object(changes) = changes {
        row.extend(changes);
    }
    platform
        .store
        .seed_row("Incident", Value::Object(row))
        .await?;
    platform
        .store
        .seed_row(
            "FormSubmission",
            json!({
                "projectId": project,
                "formId": form_id,
                "targetType": "Incident",
                "incidentId": incident,
                "submitterEmail": "customer@elsewhere.test",
                "answers": { "summary": "It is down" },
                "createdAt": now,
                "updatedAt": now,
            }),
        )
        .await?;
    Ok(incident)
}

#[tokio::test]
async fn a_requests_follow_up_is_for_who_may_read_and_edit_its_record() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let project = id();
    let (label, other_label) = (id(), id());
    for (label, name) in [(&label, "Team A"), (&other_label, "Team B")] {
        platform
            .store
            .seed_row(
                "Label",
                json!({ "_id": label, "projectId": project, "name": name, "color": "#000000" }),
            )
            .await?;
    }
    let incident = seed_reported_incident(&platform, &project, json!({})).await?;
    platform
        .store
        .seed_row(
            "IncidentLabel",
            json!({ "incidentId": incident, "labelId": label }),
        )
        .await?;

    let hold = |user: &str, rows: Vec<UserPermission>| {
        resolver().set_user_tenant_permissions(
            user,
            &project,
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    };
    let limited = |permission: &str, to: &str| {
        UserPermission::allow(permission)
            .with_scope(PermissionScope::Labels)
            .with_labels([to.to_string()])
    };
    let (owner, of_label, of_other_label, reader, page_editor) = (id(), id(), id(), id(), id());
    let owner_headers = user_headers(&owner, &project);
    let sessions = [
        (&of_label, "IncidentMember"),
        (&of_other_label, "IncidentMember"),
        (&reader, "IncidentViewer"),
        (&page_editor, "StatusPageAdmin"),
    ]
    .map(|(user, permission)| member_headers(user, &project, permission));
    let [of_label_headers, of_other_label_headers, reader_headers, page_editor_headers] = sessions;
    hold(&of_label, vec![limited("IncidentMember", &label)]);
    hold(
        &of_other_label,
        vec![limited("IncidentMember", &other_label)],
    );
    let key = api_key_headers(&project);

    let read = format!("/api/form-follow-up/Incident/{incident}");
    for (who, headers, may_read, may_change) in [
        ("owner", &owner_headers, true, true),
        ("member with its label", &of_label_headers, true, true),
        (
            "member with another label",
            &of_other_label_headers,
            false,
            false,
        ),
        ("viewer", &reader_headers, true, false),
        ("status page admin", &page_editor_headers, false, false),
        // A key edits for no person, so it answers nobody.
        ("API key", &key, true, false),
    ] {
        let answer = platform.get(&read, headers).await?;
        assert_eq!(
            answer.status == StatusCode::OK,
            may_read,
            "{who}: {}",
            answer.text()?
        );
        if may_read {
            let view = answer.json()?;
            assert_eq!(view["submitterEmail"], "customer@elsewhere.test", "{who}");
            assert!(view["submissionId"].as_str().is_some(), "{who}");
            assert!(view["people"].is_array(), "{who}");
            assert!(view["messages"].is_array(), "{who}");
            assert_eq!(view["canReply"], may_change, "{who}");
        } else {
            assert!(!answer.text()?.contains("customer@elsewhere.test"), "{who}");
        }
        let replied = platform
            .post(
                &format!("{read}/reply"),
                headers,
                &json!({ "message": "We are on it" }),
            )
            .await?;
        assert_eq!(
            replied.status == StatusCode::OK,
            may_change,
            "{who}: {}",
            replied.text()?
        );
        let added = platform
            .post(
                &format!("{read}/people"),
                headers,
                &json!({ "email": format!("{}@elsewhere.test", id()) }),
            )
            .await?;
        assert_eq!(
            added.status == StatusCode::OK,
            may_change,
            "{who}: {}",
            added.text()?
        );
    }
    // A private incident is for the people it is open to.
    let private = seed_reported_incident(&platform, &project, json!({ "isPrivate": true })).await?;
    let answer = platform
        .get(
            &format!("/api/form-follow-up/Incident/{private}"),
            &of_label_headers,
        )
        .await?;
    assert_eq!(answer.status, StatusCode::NOT_FOUND, "{}", answer.text()?);
    Ok(())
}

/// The records a form can create, the column that names each, and its name in the permissions.
const FOLLOWED: [(&str, &str, &str); 3] = [
    ("Incident", "incident", "ProjectIncident"),
    ("Alert", "alert", "Alert"),
    (
        "ScheduledMaintenance",
        "scheduledMaintenance",
        "ProjectScheduledMaintenance",
    ),
];

/// The session of a member of `project` who may edit every record a form can create and write
/// private notes on it, and holds what `of_notes` makes of the permission to read those notes.
fn editor<'a>(
    user: &'a str,
    project: &'a str,
    of_notes: impl Fn(String) -> Vec<UserPermission>,
) -> Vec<(&'a str, &'a str)> {
    let session = member_headers(user, project, "");
    let mut permissions = Vec::new();
    for (kind, _, name) in FOLLOWED {
        permissions.push(UserPermission::allow(format!("Read{name}")));
        permissions.push(UserPermission::allow(format!("Edit{name}")));
        permissions.push(UserPermission::allow(format!("Create{kind}InternalNote")));
        permissions.extend(of_notes(format!("Read{kind}InternalNote")));
    }
    let held = UserTenantAccessPermission {
        permissions,
        is_sso_sign_in_awaited: false,
    };
    resolver().set_user_tenant_permissions(user, project, held, Vec::new());
    session
}

/// That somebody is of the project opens no follow-up of its records, whichever a request
/// created: a member's or a key's permissions have to open the record and its private notes, not
/// those of other records alone, and who changes it is a person who may edit the record. The
/// request's own ID opens it to nobody.
#[tokio::test]
async fn being_of_the_project_opens_no_follow_up_of_its_records() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let (project, other_project, form_id) = (id(), id(), id());
    platform.store.seed_form(form(&form_id, &project)).await?;
    let (label, other_label) = (id(), id());
    for (label, name) in [(&label, "Team A"), (&other_label, "Team B")] {
        let row = json!({ "_id": label, "projectId": project, "name": name, "color": "#000000" });
        platform.store.seed_row("Label", row).await?;
    }
    let on = |label: &str, read: UserPermission| {
        read.with_scope(PermissionScope::Labels)
            .with_labels([label.to_string()])
    };

    let [owner, viewer, no_notes, its_notes, other_notes, no_notes_of_it] = [(); 6].map(|()| id());
    let owner = user_headers(&owner, &project);
    let viewer = member_headers(&viewer, &project, "Viewer");
    let no_notes = editor(&no_notes, &project, |_| Vec::new());
    let its_notes = editor(&its_notes, &project, |read| {
        vec![on(&label, UserPermission::allow(read))]
    });
    let other_notes = editor(&other_notes, &project, |read| {
        vec![on(&other_label, UserPermission::allow(read))]
    });
    let no_notes_of_it = editor(&no_notes_of_it, &project, |read| {
        let blocked = on(&label, UserPermission::block(read.as_str()));
        vec![UserPermission::allow(read), blocked]
    });
    let of_labels = vec![UserPermission::allow("ReadProjectLabel")];
    let label_key = api_key_holding(&project, &id(), of_labels, false);
    let bare_key = api_key_holding(&project, &id(), Vec::new(), false);
    let foreign_key = api_key_headers(&other_project);

    let mut let_through = Vec::new();
    for (kind, column, _) in FOLLOWED {
        let (state, severity, record, submission) = (id(), id(), id(), id());
        let named = |id: &str| {
            json!({
                "_id": id, "projectId": project, "name": "First", "color": "#ef4444", "order": 1,
            })
        };
        let mut row = Map::from_iter([
            ("_id".to_string(), json!(record)),
            ("projectId".to_string(), json!(project)),
            ("title".to_string(), json!("Another customer's invoice")),
            (format!("current{kind}StateId"), json!(state)),
        ]);
        let states = format!("{kind}State");
        platform.store.seed_row(&states, named(&state)).await?;
        if kind == "ScheduledMaintenance" {
            let now = Utc::now();
            row.insert("startsAt".to_string(), json!(now));
            row.insert("endsAt".to_string(), json!(now + Duration::hours(1)));
        } else {
            let severities = format!("{kind}Severity");
            platform
                .store
                .seed_row(&severities, named(&severity))
                .await?;
            row.insert(format!("{column}SeverityId"), json!(severity));
        }
        platform.store.seed_row(kind, Value::Object(row)).await?;
        let row = json!({ format!("{column}Id"): record, "labelId": label });
        platform
            .store
            .seed_row(&format!("{kind}Label"), row)
            .await?;
        let row = json!({
            "_id": submission, "projectId": project, "formId": form_id, "targetType": kind,
            format!("{column}Id"): record, "submitterEmail": "customer@elsewhere.test",
        });
        platform.store.seed_row("FormSubmission", row).await?;

        let of_record = format!("/api/form-follow-up/{kind}/{record}");
        let of_request = format!("/api/form-follow-up/{kind}/{submission}");
        let kim = json!({ "email": "kim@elsewhere.test" });
        let added = platform
            .post(&format!("{of_record}/people"), &owner, &kim)
            .await?;
        assert_eq!(added.status, StatusCode::OK, "{kind}: {}", added.text()?);
        let view = added.json()?;
        assert_eq!(view["submitterEmail"], "customer@elsewhere.test");
        let people = view["people"].as_array().into_iter().flatten();
        let kim = people
            .filter(|person| person["email"] == "kim@elsewhere.test")
            .find_map(|person| person["id"].as_str())
            .ok_or("Kim does not follow the request")?;
        let changes = [
            (
                "reply".to_string(),
                json!({ "message": "Nothing happened" }),
            ),
            (
                "people".to_string(),
                json!({ "email": "mallory@elsewhere.test" }),
            ),
            (format!("people/{kim}/remove"), json!({})),
        ];

        let stored = async || -> TestResult<Vec<Value>> {
            let notes = format!("{kind}InternalNote");
            let mut rows = Vec::new();
            for table in ["FormSubmissionFollower", "FormSubmissionMessage", &notes] {
                let of_table = format!(r#"SELECT to_jsonb(r) FROM "{table}" r ORDER BY r."_id""#);
                let of_table = sqlx::query_scalar(sqlx::AssertSqlSafe(of_table));
                rows.extend(of_table.fetch_all(&pool).await?);
            }
            Ok(rows)
        };
        let before = stored().await?;
        for (who, headers, follow_up, may_read) in [
            ("a visitor", &Vec::new(), &of_record, false),
            ("another project's key", &foreign_key, &of_record, false),
            ("a key that reads labels", &label_key, &of_record, false),
            ("a key without permissions", &bare_key, &of_record, false),
            ("who reads no notes", &no_notes, &of_record, false),
            ("who reads another label's", &other_notes, &of_record, false),
            (
                "who reads all but its label's",
                &no_notes_of_it,
                &of_record,
                false,
            ),
            ("a viewer", &viewer, &of_record, true),
            ("the owner, by the request", &owner, &of_request, false),
        ] {
            let read = platform.get(follow_up, headers).await?;
            let said = read.text()?;
            let is_read = read.status == StatusCode::OK;
            if (is_read, said.contains("elsewhere.test")) != (may_read, may_read) {
                let_through.push(format!("{kind}, {who}: {said}"));
            }
            for (change, body) in &changes {
                let path = format!("{follow_up}/{change}");
                let refused = platform.post(&path, headers, body).await?;
                let said = refused.text()?;
                if !refused.status.is_client_error() || said.contains("elsewhere.test") {
                    let_through.push(format!("{kind}, {who}: {change}: {said}"));
                }
            }
        }
        if stored().await? != before {
            let_through.push(format!("{kind}: a follow-up was changed"));
            continue;
        }
        // Who reads the notes of its label, and edits it, is one of those it is for.
        let opened = platform.get(&of_record, &its_notes).await?;
        let said = opened.text()?;
        assert_eq!(opened.status, StatusCode::OK, "{kind}: {said}");
        assert_eq!(opened.json()?["canReply"], json!(true), "{kind}: {said}");
        for (change, body) in &changes {
            let path = format!("{of_record}/{change}");
            let changed = platform.post(&path, &its_notes, body).await?;
            let said = changed.text()?;
            assert_eq!(changed.status, StatusCode::OK, "{kind}, {change}: {said}");
        }
    }
    assert!(let_through.is_empty(), "{let_through:#?}");
    Ok(())
}

/// A reply and a change of the people are answered with the conversation, so they ask for the
/// record's private notes as reading it does, before anything is written.
#[tokio::test]
async fn a_change_of_a_requests_follow_up_asks_for_the_private_notes_of_its_record() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let (project, owner, editor) = (id(), id(), id());
    let incident = seed_reported_incident(&platform, &project, json!({})).await?;
    let follow_up = format!("/api/form-follow-up/Incident/{incident}");
    let added = platform
        .post(
            &format!("{follow_up}/people"),
            &user_headers(&owner, &project),
            &json!({ "email": "kim@elsewhere.test" }),
        )
        .await?;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text()?);
    let view = added.json()?;
    let kim = view["people"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|person| person["email"] == "kim@elsewhere.test")
        .and_then(|person| person["id"].as_str())
        .ok_or("Kim does not follow the request")?;

    let editor_headers = member_headers(&editor, &project, "EditProjectIncident");
    let may = |permissions: &[&str]| {
        let permissions = permissions.iter().copied().map(UserPermission::allow);
        resolver().set_user_tenant_permissions(
            &editor,
            &project,
            UserTenantAccessPermission {
                permissions: permissions.collect(),
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    };
    let stored = async || -> TestResult<(i64, i64, i64)> {
        let rows = sqlx::query_as(
            r#"SELECT
                 (SELECT COUNT(*) FROM "FormSubmissionFollower" WHERE "deletedAt" IS NULL),
                 (SELECT COUNT(*) FROM "FormSubmissionMessage"),
                 (SELECT COUNT(*) FROM "IncidentInternalNote")"#,
        );
        Ok(rows.fetch_one(&pool).await?)
    };
    let changes = [
        ("reply".to_string(), json!({ "message": "We are on it" })),
        (
            "people".to_string(),
            json!({ "email": "lou@elsewhere.test" }),
        ),
        (format!("people/{kim}/remove"), json!({})),
    ];

    let edits = [
        "ReadProjectIncident",
        "EditProjectIncident",
        "CreateIncidentInternalNote",
    ];
    may(&edits);
    let before = stored().await?;
    for (change, body) in &changes {
        let path = format!("{follow_up}/{change}");
        let refused = platform.post(&path, &editor_headers, body).await?;
        let said = refused.text()?;
        assert_ne!(refused.status, StatusCode::OK, "{change}: {said}");
        assert!(!said.contains("elsewhere.test"), "{change}: {said}");
        assert_eq!(stored().await?, before, "{change}: {said}");
    }

    may(&[&edits[..], &["ReadIncidentInternalNote"][..]].concat());
    for (change, body) in &changes {
        let path = format!("{follow_up}/{change}");
        let done = platform.post(&path, &editor_headers, body).await?;
        assert_eq!(done.status, StatusCode::OK, "{change}: {}", done.text()?);
        let view = done.json()?;
        assert_eq!(view["submitterEmail"], "customer@elsewhere.test");
    }
    assert_eq!(stored().await?, (before.0, before.1 + 1, before.2 + 1));
    Ok(())
}

#[tokio::test]
async fn where_a_record_shows_is_told_to_who_may_write_it_on_its_projects_pages() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let platform = platform(&pool);
    let (project, other_project) = (id(), id());
    let (telling, quiet, hiding, archived, foreign) = (id(), id(), id(), id(), id());
    for (page, of) in [
        (&telling, &project),
        (&quiet, &project),
        (&foreign, &other_project),
    ] {
        platform
            .store
            .seed_status_page(status_page(page, of, true))
            .await?;
    }
    platform
        .store
        .seed_status_page(StatusPageRecord {
            show_announcements: false,
            show_scheduled_maintenance_events: false,
            ..status_page(&hiding, &project, true)
        })
        .await?;
    platform
        .store
        .seed_status_page(StatusPageRecord {
            is_archived: true,
            ..status_page(&archived, &project, true)
        })
        .await?;
    sqlx::query(
        r#"UPDATE "StatusPage" SET "sendSubscriberNotifications" = false WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&quiet)?)
    .execute(&pool)
    .await?;
    platform
        .store
        .seed_row(
            "StatusPageSubscriber",
            json!({
                "projectId": other_project,
                "statusPageId": foreign,
                "subscriberEmail": "customer@elsewhere.test",
                "isUnsubscribed": false,
                "isSubscribedToAllResources": true,
                "unsubscribeToken": "a-token",
                "isSubscriptionConfirmed": true,
                "subscriptionConfirmationToken": "another-token",
                "createdAt": Utc::now().to_rfc3339(),
                "updatedAt": Utc::now().to_rfc3339(),
            }),
        )
        .await?;

    let owner = id();
    let headers = user_headers(&owner, &project);
    for route in [
        "/api/status-page-announcement/reach",
        "/api/scheduled-maintenance/reach",
        "/api/scheduled-maintenance-template/reach",
    ] {
        for (pages, reason) in [
            (vec![], json!("NoStatusPages")),
            (vec![&hiding, &archived], json!("NoStatusPages")),
            (vec![&hiding, &quiet], json!("NotificationsOff")),
            (vec![&quiet, &telling], Value::Null),
        ] {
            let answer = platform
                .post(route, &headers, &json!({ "statusPageIds": pages }))
                .await?;
            assert_eq!(answer.status, StatusCode::OK, "{route} {}", answer.text()?);
            assert_eq!(
                answer.json()?,
                json!({ "nothingSentReason": reason }),
                "{route} {pages:?}"
            );
        }
        // Another project's page is no page of this one, and nothing is said of it.
        let answer = platform
            .post(
                route,
                &headers,
                &json!({ "statusPageIds": [telling, foreign] }),
            )
            .await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{route}");
        assert!(!answer.text()?.contains("ount"), "{}", answer.text()?);
        // Nor is it for who may not write the record.
        let viewer = id();
        let answer = platform
            .post(
                route,
                &member_headers(&viewer, &project, "Viewer"),
                &json!({ "statusPageIds": [telling] }),
            )
            .await?;
        assert!(
            answer.status.is_client_error(),
            "{route} {}",
            answer.text()?
        );
    }
    Ok(())
}

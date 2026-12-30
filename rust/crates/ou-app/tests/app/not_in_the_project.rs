//! Who is not in a project is told nothing of it and changes nothing in it, whatever they ask for:
//! the project itself, and every kind of record it has, by the addresses each kind has.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use futures::stream::{self, StreamExt};
use ou_app::AppServer;
use ou_db_pg::metadata::{current_user_column, is_server_owned_on_update};
use ou_db_pg::testing::{any_record, store_record};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use tempfile::TempDir;
use tracing::subscriber::NoSubscriber;
use uuid::Uuid;

use crate::project_mail_server::api_key;
use crate::support::{
    compose, image, master_admin_cookie, mounted, on_a_stack_of_its_own, send, signed_in_owner,
    Answer, Services, TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("not-in-the-project-", "encryption-0123456789");

/// What a change writes into a record.
const CHANGED: &str = "changed";

/// How many requests are under way at once.
const AT_ONCE: usize = 16;

/// What a request is sent with, besides its body.
type Headers<'a> = &'a [(&'a str, &'a str)];

/// A server with two projects, and who asks it for what the first one has.
struct World {
    server: AppServer,
    pool: PgPool,
    project: String,
    owner: Uuid,
    /// The other project, its owner's cookie, and a key that may do all in it.
    elsewhere: String,
    neighbour: String,
    key: String,
    /// The cookies of somebody who is in no project, and of a master admin, who is in none.
    nobody: String,
    admin: String,
    _services: Services,
    _files: TempDir,
}

impl World {
    async fn start() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let (project, owner) = (Uuid::new_v4(), Uuid::new_v4());
        signed_in_owner(&pool, &env, owner, project).await?;
        sqlx::query(r#"UPDATE "Project" SET "createdByUserId" = $1 WHERE "_id" = $2"#)
            .bind(owner)
            .bind(project)
            .execute(&pool)
            .await?;
        let elsewhere = Uuid::new_v4();
        let neighbour = signed_in_owner(&pool, &env, Uuid::new_v4(), elsewhere).await?;
        let elsewhere = elsewhere.to_string();
        let as_neighbour = [("cookie", neighbour.as_str()), ("tenantid", &elsewhere)];
        let key = api_key(&server.router, as_neighbour).await?;
        // They have left the only project they were in.
        let left = Uuid::new_v4();
        let nobody = signed_in_owner(&pool, &env, left, Uuid::new_v4()).await?;
        sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1"#)
            .bind(left)
            .execute(&pool)
            .await?;
        let admin = master_admin_cookie(&pool, &env).await?;
        Ok(Some(Self {
            server,
            pool,
            project: project.to_string(),
            owner,
            elsewhere,
            neighbour,
            key,
            nobody,
            admin,
            _services: services,
            _files: files,
        }))
    }

    async fn ask(
        &self,
        headers: Headers<'_>,
        method: Method,
        path: &str,
        body: &Value,
    ) -> TestResult<Answer> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = Body::from(body.to_string());
        send(&self.server.router, request.body(body)?).await
    }

    /// The names of the two projects, as the database has them.
    async fn names(&self) -> TestResult<Vec<String>> {
        let sql = r#"SELECT "name" FROM "Project" WHERE "_id"::text = ANY($1) ORDER BY "name""#;
        let of = vec![self.project.clone(), self.elsewhere.clone()];
        Ok(sqlx::query_scalar(sql)
            .bind(of)
            .fetch_all(&self.pool)
            .await?)
    }
}

#[test]
fn a_project_is_read_by_who_is_in_it() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::start().await? else {
            return Ok(());
        };
        let as_nobody = [("cookie", world.nobody.as_str())];
        let naming_it = [as_nobody[0], ("tenantid", world.project.as_str())];
        let as_neighbour = [("cookie", world.neighbour.as_str()), naming_it[1]];
        let one = format!("/api/project/{}/get-item", world.project);
        let (list, count) = ("/api/project/get-list", "/api/project/count");
        let named = json!({ "select": { "name": true } });
        let creator = json!({ "select": { "createdByUser": { "name": true, "email": true } } });

        // Who is in no project and names one is refused it, as somebody in another project is.
        for (path, body) in [
            (one.as_str(), &named),
            (one.as_str(), &creator),
            (list, &named),
            (list, &creator),
            (count, &json!({})),
        ] {
            let of_nobody = world.ask(&naming_it, Method::POST, path, body).await?;
            let of_neighbour = world.ask(&as_neighbour, Method::POST, path, body).await?;
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            assert_eq!(of_nobody.status, status, "{path}: {}", of_nobody.body);
            assert_eq!(of_neighbour.status, status, "{path}: {}", of_neighbour.body);
            assert_eq!(of_nobody.body, of_neighbour.body, "{path} {body}");
        }

        // Who names none is told that they have none.
        let across = [as_nobody[0], ("is-multi-tenant-query", "true")];
        for headers in [&as_nobody[..], &across[..]] {
            let listed = world.ask(headers, Method::POST, list, &named).await?;
            assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
            let listed = listed.json()?;
            assert_eq!(listed["data"], json!([]), "{listed}");
            assert_eq!(listed["count"], 0, "{listed}");
            let counted = world.ask(headers, Method::POST, count, &json!({})).await?;
            assert_eq!(counted.json()?, json!({ "count": 0 }));
            let read = world.ask(headers, Method::POST, &one, &named).await?;
            assert_eq!(read.status, StatusCode::NOT_FOUND, "{}", read.body);
        }

        // The project they make is theirs at once.
        let first = json!({ "data": { "name": "First" } });
        let made = world
            .ask(&as_nobody, Method::POST, "/api/project", &first)
            .await?;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        let made = made.json()?;
        let id = made["_id"].as_str().ok_or("the project has no id")?;
        let in_it = [as_nobody[0], ("tenantid", id)];
        let path = format!("/api/project/{id}/get-item");
        let read = world.ask(&in_it, Method::POST, &path, &named).await?;
        assert_eq!(read.status, StatusCode::OK, "{}", read.body);
        assert_eq!(read.json()?["name"], "First");
        let listed = world.ask(&across, Method::POST, list, &named).await?;
        let listed = listed.json()?;
        assert_eq!(listed["count"], 1, "{listed}");
        assert_eq!(listed["data"][0]["name"], "First", "{listed}");
        Ok(())
    })
}

/// A master admin may read and change any project: the one asked for, and never the one the request
/// is in instead of it.
#[test]
fn one_project_is_not_answered_for_another() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::start().await? else {
            return Ok(());
        };
        let in_the_first = [
            ("cookie", world.admin.as_str()),
            ("tenantid", world.project.as_str()),
        ];
        let named = json!({ "select": { "name": true } });
        for (id, status) in [
            (&world.project, StatusCode::OK),
            (&world.elsewhere, StatusCode::NOT_FOUND),
        ] {
            let path = format!("/api/project/{id}/get-item");
            let read = world
                .ask(&in_the_first, Method::POST, &path, &named)
                .await?;
            assert_eq!(read.status, status, "{}", read.body);
        }
        let other = format!("/api/project/{}", world.elsewhere);
        let renamed = json!({ "data": { "name": "Renamed" } });
        for (method, body) in [(Method::PUT, &renamed), (Method::DELETE, &json!({}))] {
            let answer = world
                .ask(&in_the_first, method.clone(), &other, body)
                .await?;
            assert!(!answer.status.is_success(), "{method}: {}", answer.body);
            assert_eq!(world.names().await?, ["Acme", "Acme"], "{method}");
        }
        Ok(())
    })
}

/// A record of the project, and where the API has records of its kind.
struct Kept {
    table: &'static PgTableDescriptor,
    path: String,
    id: Uuid,
}

impl Kept {
    /// A record of `table` in the project, its owner's where the table keeps whose it is.
    async fn store(world: &World, table: &'static PgTableDescriptor) -> TestResult<Option<Self>> {
        let (Some(path), Some(column)) = (table.crud_api_path, table.tenant_column) else {
            return Ok(None);
        };
        if column == "_id" {
            return Ok(None);
        }
        let id = Uuid::new_v4();
        let mut record = any_record(table, id, world.project.parse()?, |column| {
            !column.nullable && column.default_value.is_none()
        });
        if let Some(column) = current_user_column(table.table_name) {
            record.insert(column.to_string(), json!(world.owner));
        }
        // To come, all of them: the server's own jobs take away what has ended, as the access of
        // an MCP client.
        for column in table.columns() {
            if column.sql_type == "timestamptz" && record.contains_key(column.name) {
                record.insert(column.name.to_string(), json!("2126-12-17T10:11:12.345Z"));
            }
        }
        store_record(&world.pool, table.table_name, &record).await?;
        let path = format!("/api{path}");
        Ok(Some(Self { table, path, id }))
    }

    /// The record, as the database has it.
    async fn stored(&self, world: &World) -> TestResult<Value> {
        let table = self.table.table_name;
        let sql = format!(r#"SELECT to_jsonb(kept) FROM "{table}" kept WHERE "_id" = $1"#);
        let row = sqlx::query_scalar(AssertSqlSafe(sql)).bind(self.id);
        Ok(row.fetch_optional(&world.pool).await?.unwrap_or_default())
    }

    /// The text of it that a change writes.
    fn text(&self) -> &'static str {
        let mut columns = self.table.columns().iter();
        let text = columns.find(|column| {
            column.sql_type.starts_with("varchar")
                && column.allowed_values().is_empty()
                && !is_server_owned_on_update(self.table, column)
        });
        text.map_or("name", |column| column.name)
    }

    /// What is asked for it, one way after the other.
    fn questions(&self) -> [(Method, String, Value); 6] {
        let (path, one) = (&self.path, format!("{}/{}", self.path, self.id));
        let (id, its) = (json!({ "_id": true }), json!({ "_id": self.id }));
        let changed = json!({ "data": { self.text(): CHANGED } });
        let list = format!("{path}/get-list");
        [
            (
                Method::POST,
                format!("{one}/get-item"),
                json!({ "select": id }),
            ),
            (Method::POST, list.clone(), json!({ "select": id })),
            (Method::POST, list, json!({ "query": its, "select": id })),
            (
                Method::POST,
                format!("{path}/count"),
                json!({ "query": its }),
            ),
            (Method::PUT, one.clone(), changed),
            (Method::DELETE, one, json!({})),
        ]
    }

    /// Whether `answer` to a question keeps the record: it refuses, or, of a list or a count,
    /// says that there is no such record.
    fn is_kept_by(&self, answer: &Answer, path: &str, asked: &Value, project: &str) -> bool {
        if !answer.status.is_success() {
            return true;
        }
        let is_of_many = path.ends_with("/get-list") || path.ends_with("/count");
        let is_named = answer.body.contains(&self.id.to_string()) || answer.body.contains(project);
        let is_none = answer.json().is_ok_and(|said| said["count"] == 0);
        is_of_many && !is_named && (is_none || asked.get("query").is_none())
    }
}

#[test]
fn a_projects_records_are_kept_from_who_is_not_in_it() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::start().await? else {
            return Ok(());
        };
        // The whole log of these thousands of requests is a hundred megabytes.
        let _ = tracing::subscriber::set_global_default(NoSubscriber::default());
        let mut kept = Vec::new();
        for table in pg_tables() {
            kept.extend(Kept::store(&world, table).await?);
        }
        assert!(kept.len() > 600, "only {} kinds of records", kept.len());

        let naming_it = ("tenantid", world.project.as_str());
        let as_neighbour = ("cookie", world.neighbour.as_str());
        let callers: [(&str, Vec<(&str, &str)>); 5] = [
            ("somebody signed out", vec![naming_it]),
            (
                "somebody in no project",
                vec![("cookie", world.nobody.as_str()), naming_it],
            ),
            ("somebody in another project", vec![as_neighbour, naming_it]),
            (
                "somebody who names their own",
                vec![as_neighbour, ("tenantid", world.elsewhere.as_str())],
            ),
            (
                "another project's key",
                vec![("apikey", world.key.as_str()), naming_it],
            ),
        ];
        let mut wrong = Vec::new();
        for (who, headers) in &callers {
            let asked = kept.iter().flat_map(|kept| {
                let questions = kept.questions().into_iter();
                questions.map(move |question| (kept, question))
            });
            let world = &world;
            let answers = asked.map(|(kept, (method, path, body))| async move {
                let answer = world.ask(headers, method.clone(), &path, &body).await?;
                let is_kept = kept.is_kept_by(&answer, &path, &body, &world.project);
                let said = format!("{who}: {method} {path} {body}: {}", answer.body);
                TestResult::Ok((!is_kept).then_some(said))
            });
            let answers: Vec<_> = stream::iter(answers).buffered(AT_ONCE).collect().await;
            for answer in answers {
                wrong.extend(answer?);
            }
        }
        for kept in &kept {
            // The server's own jobs go on meanwhile: they write what they did into a record, and
            // take a chat group away that no on-call schedule is connected to.
            let now = kept.stored(&world).await?;
            if now.is_null() && kept.table.table_name != "WorkspaceUserGroup" {
                wrong.push(format!("{} is gone", kept.path));
            } else if now[kept.text()] == CHANGED {
                wrong.push(format!("{} is changed", kept.path));
            }
        }
        assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
        Ok(())
    })
}

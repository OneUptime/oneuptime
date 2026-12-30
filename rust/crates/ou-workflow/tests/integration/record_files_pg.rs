//! The files of a record handed to a workflow, over PostgreSQL as a server reads them: the images
//! its Markdown shows (Get Files From Markdown, #17801) and the files it holds (Get Attachments
//! From Record, #17879). Skipped without `OU_TEST_PG_URL` unless `OU_TEST_REQUIRE_SERVICES=1`.

use std::collections::BTreeMap;
use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Router;
use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::{find_table, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError};
use ou_schema_ir::PgColumnDescriptor;
use ou_testkit::TestPgDatabase;
use ou_workflow::components::BaseModelStore;
use ou_workflow::principal::{RunAsGrant, RunAsKind};
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, LiveIntegrationBackend,
    PgBaseModelStore, RunPrincipal, WorkflowDefinition, WorkflowEdge, WorkflowEngine,
    WorkflowGraph, WorkflowLogRecord, WorkflowNode, WorkflowRunAs, WorkflowStatus,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const WORKFLOW: &str = "wf-record-files";
const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
/// Another customer's.
const ELSEWHERE: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);

/// The guide to the steps, whose examples people copy.
const GUIDE: &str =
    include_str!("../../../../../packages/App/FeatureSet/Docs/Content/en/workflows/components.md");

const GRAPH: &[u8] = b"\x89PNG\r\n\x1a\nthe error graph";
const ROLLOUT: &[u8] = b"\x89PNG\r\n\x1a\nthe rollout of the week";
const SVG: &[u8] = b"<svg><script>alert(1)</script></svg>";
const REVIEW: &[u8] = b"%PDF-1.7 the review of the outage";

/// A file's ID, the same in every run.
fn file(number: u128) -> Uuid {
    Uuid::from_u128(0xaaaa_aaaa_0000_4000_8000_0000_0000_0000 + number)
}

/// The first block of code titled `title` that the guide has after `heading`.
fn guides_code(heading: &str, title: &str) -> Option<&'static str> {
    let (_, after) = GUIDE.split_once(&format!("\n{heading}\n"))?;
    let (_, code) = after.split_once(&format!("title=\"{title}\"\n"))?;
    Some(code.split_once("\n```")?.0)
}

/// Every name is this machine.
#[derive(Debug)]
struct Loopback;

#[async_trait]
impl DnsLookup for Loopback {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

/// Runs workflows on a database of their own, whose last step sends what it has to a mail service.
struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    records: Arc<PgBaseModelStore>,
    workflows: Arc<InMemoryWorkflowStore>,
    engine: WorkflowEngine,
    /// The bodies the mail service was sent, as they came.
    mail: Arc<Mutex<Vec<String>>>,
    mail_address: String,
}

impl Server {
    async fn start() -> TestResult<Option<Self>> {
        async fn accept(State(mail): State<Arc<Mutex<Vec<String>>>>, body: String) -> StatusCode {
            mail.lock().push(body);
            StatusCode::ACCEPTED
        }
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let mail = Arc::new(Mutex::new(Vec::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let app = Router::new().fallback(accept).with_state(Arc::clone(&mail));
        tokio::spawn(axum::serve(listener, app).into_future());

        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor, PgServiceConfig::default()));
        let records = Arc::new(PgBaseModelStore::new(pool.clone(), service));
        let workflows = Arc::new(InMemoryWorkflowStore::default());
        let queue = Arc::new(InMemoryWorkflowQueue::default());
        let mut engine = WorkflowEngine::in_memory(Arc::clone(&workflows) as _, queue as _);
        engine.model_store = Arc::clone(&records) as _;
        engine.integration_backend = Arc::new(LiveIntegrationBackend::new());
        engine.dns_lookup = Arc::new(Loopback);
        engine.config.ssrf_policy = SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("graph.test".to_string())],
            ..SsrfPolicy::default()
        };
        Ok(Some(Self {
            _database: database,
            pool,
            records,
            workflows,
            engine,
            mail,
            mail_address: format!("http://graph.test:{port}/v1.0/users/alerts/sendMail"),
        }))
    }

    /// Stores the file `id` of `project`, which `token` addresses where the Markdown shows it.
    async fn upload(
        &self,
        project: Uuid,
        id: Uuid,
        token: Option<&str>,
        (name, file_type, bytes): (&str, &str, &[u8]),
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "File"
                 ("_id", version, "projectId", "imageAccessToken", name, "fileType", slug, file)
               SELECT $1::uuid, 1, $2::uuid, $3::text, $4::text, $5::text, ($1::uuid)::text, $6::bytea"#,
        )
        .bind(id)
        .bind(project)
        .bind(token)
        .bind(name)
        .bind(file_type)
        .bind(bytes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stores a record of `table` in `project` with `held`, and what the database asks for.
    async fn record(&self, table: &str, project: Uuid, held: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let descriptor = find_table(table).ok_or("no such table")?;
        let is_asked_for =
            |column: &PgColumnDescriptor| !column.nullable && column.default_value.is_none();
        let mut row = any_record(descriptor, id, project, is_asked_for);
        row.extend(held.as_object().cloned().ok_or("held")?);
        store_record(&self.pool, table, &row).await?;
        Ok(id)
    }

    /// Puts `file` on the list of files a record keeps in `list`, by the record's `key`.
    async fn attach(&self, list: &str, key: &str, record: Uuid, file: Uuid) -> TestResult {
        let row = Map::from_iter([
            (key.to_string(), json!(record)),
            ("fileId".to_string(), json!(file)),
        ]);
        store_record(&self.pool, list, &row).await?;
        Ok(())
    }

    /// Runs `steps` one after another, the first the trigger, for the record `id`.
    async fn run(&self, steps: &[(&str, &str, Value)], id: Uuid) -> TestResult<WorkflowLogRecord> {
        let edges = steps.windows(2).map(|pair| WorkflowEdge {
            source_node_id: pair[0].0.to_string(),
            source_port_id: "success".to_string(),
            target_node_id: pair[1].0.to_string(),
        });
        let nodes = steps
            .iter()
            .enumerate()
            .map(|(place, (id, component_id, arguments))| WorkflowNode {
                id: id.to_string(),
                component_id: component_id.to_string(),
                is_trigger: place == 0,
                arguments: arguments.as_object().cloned().unwrap_or_default(),
                title: None,
            });
        self.workflows.upsert_workflow(WorkflowDefinition {
            id: WORKFLOW.to_string(),
            project_id: PROJECT.to_string(),
            name: "Email the files".to_string(),
            is_enabled: true,
            is_archived: false,
            trigger_id: steps.first().map(|(_, trigger, _)| trigger.to_string()),
            trigger_arguments: Map::new(),
            webhook_secret_key: None,
            webhook_signing_secret: None,
            incoming_email_secret_key: None,
            run_as: WorkflowRunAs::Default,
            graph: WorkflowGraph {
                nodes: nodes.collect(),
                edges: edges.collect(),
            },
        });
        let request = ExecuteWorkflowRequest {
            workflow_id: WORKFLOW.to_string(),
            workflow_log_id: None,
            data: json!({ "_id": id }).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: Vec::new(),
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        };
        Ok(self.engine.execute(request).await?)
    }

    /// Runs Get Attachments From Record for `table`'s record `id`, and a step that sends `body`:
    /// what was sent, and the run.
    async fn attachments_of(
        &self,
        table: &str,
        id: Uuid,
        body: &str,
    ) -> TestResult<(String, WorkflowLogRecord)> {
        let steps = [
            ("manual-1", "manual", json!({})),
            (
                "files-1",
                "get-attachments-from-record",
                json!({ "recordType": table, "recordId": id }),
            ),
            (
                "post-1",
                "api-post",
                json!({ "url": self.mail_address, "request-body": body }),
            ),
        ];
        let log = self.run(&steps, id).await?;
        assert_eq!(Uuid::parse_str(&log.id)?.get_version_num(), 7);
        assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
        let sent = self.mail.lock().pop().ok_or("nothing was sent")?;
        Ok((sent, log))
    }

    /// How many files `run` is handed by either step of `table`'s record `id`, or why none.
    async fn read_as(
        &self,
        run: &RunPrincipal,
        table: &str,
        id: Uuid,
    ) -> TestResult<[Result<usize, String>; 2]> {
        let table = find_table(table).ok_or("no such table")?;
        let shown = self.records.markdown_files(table, run, id).await;
        let held = self.records.attachments(table, run, id).await;
        Ok([
            shown.map(|found| found.files.len()),
            held.map(|found| found.files.len()),
        ]
        .map(|read| read.map_err(|error| error.to_string())))
    }
}

/// Everything the step hands on.
const FILES: &str = r#"{
  "files": {{local.components.files-1.returnValues.files}},
  "count": {{local.components.files-1.returnValues.count}},
  "leftOut": {{local.components.files-1.returnValues.leftOut}}
}"#;

/// What it says of the files, without them.
const LEFT_OUT: &str = r#"{
  "count": {{local.components.files-1.returnValues.count}},
  "leftOut": {{local.components.files-1.returnValues.leftOut}}
}"#;

/// What a custom field keeps of a file.
fn kept(id: Uuid) -> Value {
    json!({ "fileId": id, "name": "as it was called", "fileType": "text/plain", "size": 1 })
}

/// The names, fields and reasons of the entries under `list`, as they were handed on.
fn told(values: &Value, list: &str) -> Vec<Value> {
    let entries = values[list].as_array().into_iter().flatten();
    entries
        .map(|entry| match entry.get("reason") {
            Some(reason) => json!([entry["name"], entry["fields"], reason]),
            None => json!([entry["name"], entry["fields"]]),
        })
        .collect()
}

/// The email the guide builds from an incident, with its settings and its code as they stand
/// there: each image is attached once and shown wherever the description shows it.
#[tokio::test]
async fn the_guides_email_shows_each_image_wherever_the_description_does() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    for (number, token, picture) in [
        (1, "cafe0001", ("errors.png", "image/png", GRAPH)),
        (2, "cafe0002", ("rollout.png", "image/png", ROLLOUT)),
        (3, "cafe0003", ("plan.svg", "image/svg+xml", SVG)),
    ] {
        server
            .upload(PROJECT, file(number), Some(token), picture)
            .await?;
    }
    let incident = json!({
        "title": "Checkout fails",
        "description": "Since 14:00 <all> fail:\n\n![Errors](https://oneuptime.example/file/image/access-token/cafe0001)\n\nAgain ![errors](/file/image/access-token/cafe0001), after ![the rollout](/file/image/access-token/cafe0002).\n\n![Plan](/file/image/access-token/cafe0003)",
    });
    let incident = server.record("Incident", PROJECT, incident).await?;

    let build = "### Build the message";
    let record_id = "{{local.components.incident-on-create-1.returnValues.model._id}}";
    let message = "{{local.components.javascript-1.returnValues.returnValue}}";
    assert!(GUIDE.contains(record_id) && GUIDE.contains(message));
    let steps = [
        (
            "incident-on-create-1",
            "incident-on-create",
            json!({ "select": { "title": true, "description": true } }),
        ),
        (
            "get-files-from-markdown-1",
            "get-files-from-markdown",
            json!({ "recordType": "Incident", "recordId": record_id }),
        ),
        (
            "javascript-1",
            "javascript",
            json!({
                "arguments": guides_code(build, "Arguments").ok_or("no arguments in the guide")?,
                "code": guides_code(build, "JavaScript Code").ok_or("no code in the guide")?,
            }),
        ),
        (
            "api-post-1",
            "api-post",
            json!({ "url": server.mail_address, "request-body": message }),
        ),
    ];
    let log = server.run(&steps, incident).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);

    let sent = server.mail.lock().pop().ok_or("nothing was sent")?;
    let attached = |name: &str, content_id: &str, bytes: &str| {
        json!({
            "@odata.type": "#microsoft.graph.fileAttachment",
            "name": name,
            "contentType": "image/png",
            "contentBytes": bytes,
            "contentId": content_id,
            "isInline": true
        })
    };
    let (errors, rollout) = (
        "image-47f78223f4a72055f0547cf5",
        "image-2b16cbfa5649f59dbf9c700f",
    );
    assert_eq!(
        serde_json::from_str::<Value>(&sent)?,
        json!({
            "message": {
                "subject": "Checkout fails",
                "body": {
                    "contentType": "HTML",
                    "content": format!(
                        "<p>Since 14:00 &lt;all&gt; fail:</p>\n\
                         <p><img src=\"cid:{errors}\" alt=\"Errors\"></p>\n\
                         <p>Again <img src=\"cid:{errors}\" alt=\"errors\">, after <img src=\"cid:{rollout}\" alt=\"the rollout\">.</p>\n\
                         <p>![Plan](/file/image/access-token/cafe0003)</p>"
                    )
                },
                "toRecipients": [{ "emailAddress": { "address": "oncall@example.com" } }],
                "attachments": [
                    attached("errors.png", errors, "iVBORw0KGgp0aGUgZXJyb3IgZ3JhcGg="),
                    attached("rollout.png", rollout, "iVBORw0KGgp0aGUgcm9sbG91dCBvZiB0aGUgd2Vlaw==")
                ]
            },
            "saveToSentItems": false
        })
    );

    // The run says what it found, and shows no file's data.
    for line in [
        "Found 2 images in the Incident's Markdown.",
        "Left out \"plan.svg\": Only pictures such as PNG, JPEG, GIF and WebP are handed out. An SVG can carry script, so it is left out.",
    ] {
        assert!(log.logs.contains(line), "{line}\n{}", log.logs);
    }
    assert!(!log.logs.contains("iVBORw0KGgp"), "{}", log.logs);
    let step = log
        .step_trace
        .iter()
        .find(|step| step.node_id == steps[1].0);
    let values = &step.ok_or("the step left no trace")?.return_values;
    assert_eq!(values["files"], json!("[REDACTED]"));
    assert_eq!(values["count"], json!(2));
    assert_eq!(
        values["leftOut"][0]["urls"],
        json!(["/file/image/access-token/cafe0003"])
    );
    Ok(())
}

/// The record's own list comes first, then its file custom fields in the order they were made. A
/// file two of them hold is one file, which names both.
#[tokio::test]
async fn a_record_hands_out_the_files_it_holds() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    for (number, stored) in [
        (1, ("review.pdf", "application/pdf", REVIEW)),
        (2, ("runbook.md", "text/markdown", b"# Restart it" as &[u8])),
        (3, ("errors.csv", "text/csv", b"at,count\n14:00,512\n")),
        (4, ("ticket.txt", "text/plain", b"not in a file field")),
        (5, ("gone.txt", "text/plain", b"of a deleted field")),
    ] {
        server.upload(PROJECT, file(number), None, stored).await?;
    }
    for (project, name, kind, made, deleted) in [
        (PROJECT, "Evidence", "MultipleFiles", "2026-02-01", None),
        (PROJECT, "Runbook", "File", "2026-01-01", None),
        (PROJECT, "Ticket", "Text", "2025-12-01", None),
        (PROJECT, "Gone", "File", "2025-12-01", Some("2026-03-01")),
        (ELSEWHERE, "Ticket", "File", "2025-12-01", None),
    ] {
        let field = json!({
            "name": name, "customFieldType": kind, "createdAt": made, "deletedAt": deleted
        });
        server.record("IncidentCustomField", project, field).await?;
    }
    let held = json!({
        "Evidence": [kept(file(3)), kept(file(1)), kept(file(3))],
        "Runbook": kept(file(2)),
        "Ticket": file(4),
        "Gone": kept(file(5)),
    });
    let incident = json!({ "customFields": held });
    let incident = server.record("Incident", PROJECT, incident).await?;
    let list = "IncidentPostmortemAttachmentFile";
    server.attach(list, "incidentId", incident, file(1)).await?;

    let (sent, log) = server.attachments_of("Incident", incident, FILES).await?;
    let first = r#"{"files":[{"name":"review.pdf","mimeType":"application/pdf","sizeInBytes":33,"base64":"JVBERi0xLjcgdGhlIHJldmlldyBvZiB0aGUgb3V0YWdl","contentId":"attachment-849d564b958ce45cd11778c7","fields":["postmortemAttachments","Evidence"]},"#;
    assert!(sent.starts_with(first), "{sent}");
    let values: Value = serde_json::from_str(&sent)?;
    assert_eq!(
        told(&values, "files"),
        [
            json!(["review.pdf", ["postmortemAttachments", "Evidence"]]),
            json!(["runbook.md", ["Runbook"]]),
            json!(["errors.csv", ["Evidence"]]),
        ]
    );
    assert_eq!(
        (&values["count"], &values["leftOut"]),
        (&json!(3), &json!([]))
    );
    assert!(
        log.logs.contains("Found 3 files the Incident holds."),
        "{}",
        log.logs
    );
    assert!(!log.logs.contains("JVBERi0xLjcg"), "{}", log.logs);

    let note = json!({ "incidentId": incident, "note": "The review is attached." });
    let note = server.record("IncidentInternalNote", PROJECT, note).await?;
    let list = "IncidentInternalNoteFile";
    server
        .attach(list, "incidentInternalNoteId", note, file(1))
        .await?;
    let (sent, _) = server
        .attachments_of("IncidentInternalNote", note, FILES)
        .await?;
    let values: Value = serde_json::from_str(&sent)?;
    assert_eq!(
        told(&values, "files"),
        [json!(["review.pdf", ["attachments"]])]
    );
    Ok(())
}

/// A file that is not handed out is left out with the reason, which the run's log says as well.
#[tokio::test]
async fn a_file_that_is_not_handed_out_is_told_with_the_reason() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    const MEGABYTE: usize = 1024 * 1024;
    let (huge, half) = (vec![b'x'; 10 * MEGABYTE + 1], vec![b'x'; 6 * MEGABYTE]);
    for (number, stored) in [
        (3, ("plan.svg", "image/svg+xml", SVG)),
        (4, ("page.pdf", "application/pdf", b"<html>" as &[u8])),
        (5, ("huge.txt", "text/plain", huge.as_slice())),
        (6, ("half.txt", "text/plain", half.as_slice())),
        (7, ("other-half.txt", "text/plain", half.as_slice())),
    ] {
        server.upload(PROJECT, file(number), None, stored).await?;
    }
    let theirs = ("theirs.txt", "text/plain", b"theirs" as &[u8]);
    server.upload(ELSEWHERE, file(1), None, theirs).await?;
    let deleted = ("deleted.txt", "text/plain", b"deleted" as &[u8]);
    server.upload(PROJECT, file(2), None, deleted).await?;
    sqlx::query(r#"UPDATE "File" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(file(2))
        .execute(&server.pool)
        .await?;
    for number in 101..=120 {
        let name = format!("{number}.txt");
        let small = (name.as_str(), "text/plain", b"small" as &[u8]);
        server.upload(PROJECT, file(number), None, small).await?;
    }
    let beyond = ("beyond.txt", "text/plain", b"never looked up" as &[u8]);
    server.upload(PROJECT, file(900), None, beyond).await?;

    let field = json!({ "name": "Evidence", "customFieldType": "MultipleFiles" });
    server.record("IncidentCustomField", PROJECT, field).await?;
    // Twenty are handed out: half.txt and the first nineteen small ones. A hundred are looked up.
    let looked_up = (1..=7).chain(101..=120).chain(201..=273);
    let evidence: Vec<Value> = looked_up.chain([900]).map(|n| kept(file(n))).collect();
    assert_eq!(evidence.len(), 101);
    let incident = json!({ "customFields": { "Evidence": evidence } });
    let incident = server.record("Incident", PROJECT, incident).await?;

    let (sent, log) = server
        .attachments_of("Incident", incident, LEFT_OUT)
        .await?;
    let values: Value = serde_json::from_str(&sent)?;
    assert_eq!(values["count"], json!(20));
    let left_out = told(&values, "leftOut");
    let evidence = ["Evidence"];
    assert_eq!(
        left_out[..7],
        [
            json!([null, evidence, "NotFound"]),
            json!([null, evidence, "NotFound"]),
            json!(["plan.svg", evidence, "NotAllowed"]),
            json!(["page.pdf", evidence, "NotAllowed"]),
            json!(["huge.txt", evidence, "TooLarge"]),
            json!(["other-half.txt", evidence, "OverTotalSize"]),
            json!(["120.txt", evidence, "TooMany"]),
        ]
    );
    assert_eq!(left_out.len(), 81);
    assert_eq!(left_out.last(), Some(&json!([null, evidence, "TooMany"])));
    for line in [
        "Found 20 files the Incident holds.",
        "Left out a file of Evidence: No file of this project the workflow may see has this id. It may have been deleted, or belong to another project.",
        "Left out \"plan.svg\": Only documents, spreadsheets, presentations, pictures, text, data, archives and packet captures that hold what their type says are handed out. An SVG can carry script, so it is left out.",
        "Left out \"huge.txt\": It is larger than 10\u{a0}MB, the most one file may be.",
        "Left out \"other-half.txt\": With the files before it, it would come to more than 10\u{a0}MB, the most one read hands out.",
        "Left out \"120.txt\": The record holds more than 20 files. Only the first 20 are handed out.",
    ] {
        assert!(log.logs.contains(line), "{line}\n{}", log.logs);
    }
    assert!(!log.logs.contains("theirs.txt") && !log.logs.contains("deleted.txt"));
    Ok(())
}

/// A record the workflow may not read hands out nothing, and answers as one that is not there: a
/// private incident, a note on one, another project's. A role that may read incidents but not
/// their notes is refused the files of a note.
#[tokio::test]
async fn a_record_the_workflow_may_not_read_hands_out_nothing() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let (picture, token) = (("errors.png", "image/png", GRAPH), Some("cafe0001"));
    server.upload(PROJECT, file(1), token, picture).await?;
    let (picture, token) = (("errors.png", "image/png", GRAPH), Some("cafe0002"));
    server.upload(ELSEWHERE, file(2), token, picture).await?;
    let shows = |token: &str| format!("![errors](/file/image/access-token/{token})");
    let mut incidents = Vec::new();
    for (project, token, attached, is_private) in [
        (PROJECT, "cafe0001", file(1), false),
        (PROJECT, "cafe0001", file(1), true),
        (ELSEWHERE, "cafe0002", file(2), false),
    ] {
        let incident = json!({ "description": shows(token), "isPrivate": is_private });
        let incident = server.record("Incident", project, incident).await?;
        let list = "IncidentPostmortemAttachmentFile";
        server
            .attach(list, "incidentId", incident, attached)
            .await?;
        let note = json!({ "incidentId": incident, "note": shows(token) });
        let note = server.record("IncidentInternalNote", project, note).await?;
        let (list, key) = ("IncidentInternalNoteFile", "incidentInternalNoteId");
        server.attach(list, key, note, attached).await?;
        incidents.push((incident, note));
    }
    let (open, note) = incidents[0];
    let run = RunPrincipal {
        project_id: PROJECT.to_string(),
        workflow_id: Uuid::new_v4().to_string(),
        ..RunPrincipal::default()
    };
    assert_eq!(
        server.read_as(&run, "Incident", open).await?,
        [Ok(1), Ok(1)]
    );
    let of_note = server.read_as(&run, "IncidentInternalNote", note).await?;
    assert_eq!(of_note, [Ok(1), Ok(1)]);

    let not_there = |kind: &str| {
        let refused = || Err(format!("{kind} not found."));
        [refused(), refused()]
    };
    let unknown = (Uuid::new_v4(), Uuid::new_v4());
    for (incident, note) in incidents.iter().skip(1).copied().chain([unknown]) {
        assert_eq!(
            server.read_as(&run, "Incident", incident).await?,
            not_there("Incident")
        );
        let table = "IncidentInternalNote";
        assert_eq!(
            server.read_as(&run, table, note).await?,
            not_there("Incident Internal Note")
        );
    }

    let reads_incidents = RunPrincipal {
        run_as: WorkflowRunAs::ProjectOwner,
        grant: Some(RunAsGrant {
            run_as: RunAsKind::CustomRole,
            custom_role_name: Some("Incident readers".to_string()),
            role_permissions: vec![UserPermission::allow("ReadProjectIncident")],
            ..RunAsGrant::default()
        }),
        ..run
    };
    let of_incident = server.read_as(&reads_incidents, "Incident", open).await?;
    assert_eq!(of_incident, [Ok(1), Ok(1)]);
    let table = "IncidentInternalNote";
    for refused in server.read_as(&reads_incidents, table, note).await? {
        let refusal = refused.err().ok_or("the note's files were handed out")?;
        assert!(refusal.contains("permission"), "{refusal}");
    }
    Ok(())
}

/// A record that cannot be read takes the step's Error output, which hands on why.
#[tokio::test]
async fn a_record_that_is_not_there_takes_error_with_the_reason() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    for component in ["get-files-from-markdown", "get-attachments-from-record"] {
        let missing = Uuid::new_v4();
        let settings = json!({ "recordType": "Incident", "recordId": missing });
        let steps = [
            ("manual-1", "manual", json!({})),
            ("files-1", component, settings),
        ];
        let log = server.run(&steps, missing).await?;
        // Nothing is connected to the output, so the run fails.
        assert_eq!(log.workflow_status, WorkflowStatus::Error, "{component}");
        let step = log.step_trace.iter().find(|step| step.node_id == "files-1");
        let step = step.ok_or("the step left no trace")?;
        assert_eq!(step.execute_port, "error", "{component}");
        assert_eq!(
            step.return_values,
            json!({ "error": "Incident not found." })
        );
        assert!(log.logs.contains("Incident not found."), "{}", log.logs);
    }
    Ok(())
}

//! The postmortem document stores, keeping documents as Node's `IncidentPostmortemDocumentService`
//! keeps them: in memory, and over Node's tables in a database of this file's own (skipped where
//! no PostgreSQL is set up for tests). Every scenario runs on both, and must pass on both. The
//! statements are Node's own; what Node writes is read here, and what is written here Node reads.

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use futures::future::BoxFuture;
use ou_realtime::collaborative_document::node_type;
use ou_realtime::postmortem::{ADD_EDIT, INSERT_DOCUMENT, NODE_STATEMENTS};
use ou_realtime::*;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Barrier;
use uuid::Uuid;
use yrs::block::{
    BLOCK_ITEM_STRING_REF_NUMBER, BLOCK_ITEM_TYPE_REF_NUMBER, HAS_ORIGIN, HAS_RIGHT_ORIGIN,
};
use yrs::encoding::write::Write as _;
use yrs::types::{TYPE_REFS_XML_ELEMENT, TYPE_REFS_XML_TEXT};
use yrs::updates::decoder::Decode as _;
use yrs::updates::encoder::Encode as _;
use yrs::{
    merge_updates_v1, Doc, GetString as _, ReadTxn as _, StateVector, Text as _, Transact as _,
    Update, XmlElementPrelim, XmlFragment as _, XmlOut, XmlTextPrelim,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A postmortem note, as Node made the document of it (`createYDocFromMarkdown`), and a page's
/// edit of that document, made by yjs: `node` running Node's `DocumentYjs` over this note.
const NODE_NOTE: &str = "## Impact\n\nCustomers could not sign in.";
const NODE_STATE: &str = "AQffnMWoDgAHAQdkZWZhdWx0AwdoZWFkaW5nBwDfnMWoDgAGBADfnMWoDgEGSW1wYWN0KADfnMWoDgAFbGV2ZWwBfQKH35zFqA4AAwlwYXJhZ3JhcGgHAN+cxagOCQYEAN+cxagOChxDdXN0b21lcnMgY291bGQgbm90IHNpZ24gaW4uAA==";
const NODE_STATE_XML: &str =
    r#"<heading level="2">Impact</heading><paragraph>Customers could not sign in.</paragraph>"#;
const NODE_EDIT: &str = "AQGBuYSgCACE35zFqA4mFSBTaWduLWlucyB3b3JrIGFnYWluLgA=";
const NODE_EDITED_XML: &str = r#"<heading level="2">Impact</heading><paragraph>Customers could not sign in. Sign-ins work again.</paragraph>"#;

/// The document of an empty note, as Node makes it.
const NODE_SEED: &str = "AQHa2LKODQAHAQdkZWZhdWx0AwlwYXJhZ3JhcGgA";

/// Node's document with its page's edit, folded into one state here. Node reads it as
/// `## Impact\n\nCustomers could not sign in. Sign-ins work again.`: Common's
/// `IncidentPostmortemDocumentRustRows.test.ts` holds the same state.
const RUST_FOLDED_STATE: &str = "AgffnMWoDgAHAQdkZWZhdWx0AwdoZWFkaW5nBwDfnMWoDgAGBADfnMWoDgEGSW1wYWN0KADfnMWoDgAFbGV2ZWwBfQKH35zFqA4AAwlwYXJhZ3JhcGgHAN+cxagOCQYEAN+cxagOChxDdXN0b21lcnMgY291bGQgbm90IHNpZ24gaW4uAYG5hKAIAITfnMWoDiYVIFNpZ24taW5zIHdvcmsgYWdhaW4uAA==";

/// Runs each scenario over the in-memory store, in a world of its own, and every scenario
/// over Node's tables in one database (made once: a database takes a while to make), one after
/// another.
macro_rules! scenarios {
    ($($name:ident),* $(,)?) => {
        $(
            mod $name {
                #[tokio::test]
                async fn in_memory() -> super::TestResult {
                    let world = super::World::new(super::Backend::Memory)
                        .await?
                        .ok_or("the in-memory store is always there")?;
                    super::$name(&world).await
                }
            }
        )*

        #[tokio::test]
        async fn every_scenario_over_postgres() -> TestResult {
            let world = ou_testkit::or_skip!(World::new(Backend::Postgres).await?);
            $(
                $name(&world)
                    .await
                    .map_err(|e| format!("{}: {e}", stringify!($name)))?;
            )*
            Ok(())
        }
    };
}

scenarios!(
    an_empty_note_s_postmortem_is_made_once_as_node_makes_it,
    an_edit_is_kept_and_handed_to_whoever_opens_the_postmortem,
    an_edit_that_brings_nothing_is_no_edit,
    an_edit_that_cannot_be_kept_is_refused_as_node_refuses_it,
    a_postmortem_grows_only_as_large_as_it_may,
    a_long_log_is_folded_into_the_state,
    a_postmortem_of_an_incident_that_is_gone_is_not_opened,
    a_note_written_before_the_postmortem_opened_opens_as_node_makes_it,
    an_external_note_written_elsewhere_is_merged_on_open_keeping_unsaved_edits,
    an_edit_records_who_mentioned_whom_first_in_the_session,
    a_rejoining_page_sending_known_state_is_not_marked_changed,
    write_back_folds_edits_updates_incident_note_and_merges_external_edits,
    settle_closes_idle_session_creates_version_feed_and_mention_dispatches,
    settle_due_documents_sweeps_pending_and_idle_documents,
    a_page_is_handed_what_it_lacks,
    the_rows_node_writes_are_read_and_written_alike,
    elements_nested_further_with_every_edit_are_refused_in_the_end,
    a_paragraph_in_a_text_is_dropped_and_the_note_is_still_written,
    a_document_that_cannot_be_read_is_a_failure,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Memory,
    Postgres,
}

/// A project to make incidents in, with the database of Node's tables, if there is one.
struct World {
    pool: Option<PgPool>,
    project: Uuid,
    _database: Option<TestPgDatabase>,
}

#[derive(Debug, Default)]
struct RecordingMentionNotifier {
    dispatches: Arc<Mutex<Vec<PostmortemMentionDispatch>>>,
    /// Whether what the messages say cannot be read now.
    cannot_read: AtomicBool,
    /// Where servers that tell of the same mention wait for each other, their messages written.
    meeting: Option<Arc<Barrier>>,
}

impl RecordingMentionNotifier {
    fn dispatches(&self) -> Vec<PostmortemMentionDispatch> {
        self.dispatches.lock().clone()
    }
}

#[async_trait]
impl PostmortemMentionNotifier for RecordingMentionNotifier {
    async fn prepare(
        &self,
        dispatch: &PostmortemMentionDispatch,
    ) -> Result<BoxFuture<'static, ()>, String> {
        if let Some(meeting) = &self.meeting {
            meeting.wait().await;
        }
        if self.cannot_read.load(Ordering::SeqCst) {
            return Err("the incident cannot be read now".to_string());
        }
        let (dispatches, dispatch) = (Arc::clone(&self.dispatches), dispatch.clone());
        Ok(Box::pin(async move { dispatches.lock().push(dispatch) }))
    }
}

impl World {
    async fn new(backend: Backend) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let project = Uuid::new_v4();
        let Backend::Postgres = backend else {
            return Ok(Some(Self {
                pool: None,
                project,
                _database: None,
            }));
        };
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Postmortems', $2)"#,
        )
        .bind(project)
        .bind(format!("postmortems-{project}"))
        .execute(&pool)
        .await?;
        for (table, id) in [
            ("IncidentState", state_of(project)),
            ("IncidentSeverity", severity_of(project)),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'One', 'one', '#000000', 1)"#
            )))
            .bind(id)
            .bind(project)
            .execute(&pool)
            .await?;
        }
        Ok(Some(Self {
            pool: Some(pool),
            project,
            _database: Some(database),
        }))
    }

    /// Postmortem documents kept within `limits`.
    fn documents(&self, limits: PostmortemDocumentLimits) -> Documents {
        let notifier = Arc::new(RecordingMentionNotifier::default());
        match &self.pool {
            None => {
                let memory = Arc::new(
                    InMemoryPostmortemDocumentStore::with_limits(limits)
                        .with_mention_notifier(notifier.clone())
                        .with_dashboard_url("https://oneuptime.test/dashboard"),
                );
                Documents {
                    store: memory.clone(),
                    memory: Some(memory),
                    pool: None,
                    project: self.project,
                    notifier,
                }
            }
            Some(pool) => Documents {
                store: Arc::new(
                    PgPostmortemDocumentStore::new(pool.clone())
                        .with_limits(limits)
                        .with_mention_notifier(notifier.clone())
                        .with_dashboard_url("https://oneuptime.test/dashboard"),
                ),
                memory: None,
                pool: Some(pool.clone()),
                project: self.project,
                notifier,
            },
        }
    }
}

fn state_of(project: Uuid) -> Uuid {
    Uuid::from_u128(project.as_u128() ^ 1)
}

fn severity_of(project: Uuid) -> Uuid {
    Uuid::from_u128(project.as_u128() ^ 2)
}

/// A store, and the incidents it keeps documents of.
struct Documents {
    store: Arc<dyn PostmortemDocumentStore>,
    memory: Option<Arc<InMemoryPostmortemDocumentStore>>,
    pool: Option<PgPool>,
    project: Uuid,
    notifier: Arc<RecordingMentionNotifier>,
}

impl Documents {
    /// An incident whose postmortem note is `note`; deleted, if `is_deleted`.
    async fn incident_of(
        &self,
        note: &str,
        is_deleted: bool,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        if let Some(memory) = &self.memory {
            memory.set_incident(&id.to_string(), (!is_deleted).then_some(note));
        }
        if let Some(pool) = &self.pool {
            sqlx::query(
                r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "postmortemNote", "deletedAt") VALUES ($1, 1, $2, 'Incident', $3, $4, $5, $6, CASE WHEN $7 THEN now() END)"#,
            )
            .bind(id)
            .bind(self.project)
            .bind(format!("incident-{id}"))
            .bind(state_of(self.project))
            .bind(severity_of(self.project))
            .bind(note)
            .bind(is_deleted)
            .execute(pool)
            .await?;
        }
        Ok(id.to_string())
    }

    async fn incident(&self, note: &str) -> Result<String, Box<dyn std::error::Error>> {
        self.incident_of(note, false).await
    }

    /// Simulates an external write to `Incident.postmortemNote` (API, template, AI).
    async fn update_incident_note(&self, incident: &str, note: &str) -> TestResult {
        if let Some(memory) = &self.memory {
            memory.set_incident(incident, Some(note));
        }
        if let Some(pool) = &self.pool {
            sqlx::query(
                r#"UPDATE "Incident" SET "postmortemNote" = $2, "updatedAt" = now() WHERE "_id" = $1"#,
            )
            .bind(Uuid::parse_str(incident)?)
            .bind(note)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Reads the current `Incident.postmortemNote`.
    async fn read_incident_note(
        &self,
        incident: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        if let Some(memory) = &self.memory {
            return Ok(memory.incident_note(incident).unwrap_or_default());
        }
        if let Some(pool) = &self.pool {
            let note: Option<String> =
                sqlx::query_scalar(r#"SELECT "postmortemNote" FROM "Incident" WHERE "_id" = $1"#)
                    .bind(Uuid::parse_str(incident)?)
                    .fetch_one(pool)
                    .await?;
            return Ok(note.unwrap_or_default());
        }
        Ok(String::new())
    }

    /// Rewinds `lastEditedAt` to test settle sweeps & idle session closing deterministically.
    async fn rewind_last_edited_at(&self, incident: &str, at: chrono::DateTime<Utc>) -> TestResult {
        if let Some(memory) = &self.memory {
            memory.set_last_edited_at(incident, at);
        }
        if let Some(pool) = &self.pool {
            sqlx::query(
                r#"UPDATE "IncidentPostmortemDocument" SET "lastEditedAt" = $2 WHERE "incidentId" = $1"#,
            )
            .bind(Uuid::parse_str(incident)?)
            .bind(at)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    async fn open_for_page(
        &self,
        incident: &str,
        state_vector: &[u8],
    ) -> Result<
        Result<PostmortemDocumentOpening, PostmortemDocumentRefusal>,
        Box<dyn std::error::Error>,
    > {
        let project = self.project.to_string();
        Ok(self
            .store
            .open_document_for_page(&project, incident, state_vector)
            .await)
    }

    async fn edit_with_known(
        &self,
        incident: &str,
        update: &[u8],
        editor: Option<&str>,
        known: Option<&PostmortemDocumentKnownState>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        let project = self.project.to_string();
        self.store
            .apply_update_with_known(&project, incident, update, editor, known)
            .await
    }

    async fn versions(&self, incident: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        if let Some(memory) = &self.memory {
            return Ok(memory
                .versions(incident)
                .into_iter()
                .map(|v| {
                    json!({
                        "_id": v.id,
                        "projectId": v.project_id,
                        "incidentId": v.incident_id,
                        "markdown": v.markdown,
                        "kind": v.kind,
                        "editorUserIds": v.editor_user_ids,
                        "createdByUserId": v.created_by_user_id,
                    })
                })
                .collect());
        }
        if let Some(pool) = &self.pool {
            let rows: Vec<Value> = sqlx::query_scalar(
                r#"SELECT row_to_json(v) FROM "IncidentPostmortemVersion" v WHERE "incidentId" = $1 ORDER BY "createdAt" ASC"#,
            )
            .bind(Uuid::parse_str(incident)?)
            .fetch_all(pool)
            .await?;
            return Ok(rows);
        }
        Ok(Vec::new())
    }

    async fn feed_items(&self, incident: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        if let Some(memory) = &self.memory {
            return Ok(memory
                .feed_items(incident)
                .into_iter()
                .map(|f| {
                    json!({
                        "_id": f.id,
                        "projectId": f.project_id,
                        "incidentId": f.incident_id,
                        "feedInfoInMarkdown": f.feed_info_in_markdown,
                        "incidentFeedEventType": f.event_type,
                        "userId": f.user_id,
                    })
                })
                .collect());
        }
        if let Some(pool) = &self.pool {
            let rows: Vec<Value> = sqlx::query_scalar(
                r#"SELECT row_to_json(f) FROM "IncidentFeed" f WHERE "incidentId" = $1 ORDER BY "createdAt" ASC"#,
            )
            .bind(Uuid::parse_str(incident)?)
            .fetch_all(pool)
            .await?;
            return Ok(rows);
        }
        Ok(Vec::new())
    }

    /// The document a page holding `state_vector` is handed: what it lacks, and the
    /// document's state vector.
    async fn open(
        &self,
        incident: &str,
        state_vector: &[u8],
    ) -> Result<Result<(Vec<u8>, Vec<u8>), PostmortemDocumentRefusal>, Box<dyn std::error::Error>>
    {
        let project = self.project.to_string();
        match self
            .store
            .open_document(&project, incident, state_vector)
            .await
        {
            Ok((update, state_vector)) => Ok(Ok((
                STANDARD.decode(update)?,
                STANDARD.decode(state_vector)?,
            ))),
            Err(refusal) => Ok(Err(refusal)),
        }
    }

    /// A page that opened the incident's postmortem.
    async fn page(&self, incident: &str) -> Result<Page, Box<dyn std::error::Error>> {
        let (update, _) = self
            .open(incident, &[])
            .await?
            .map_err(|r| format!("{r:?}"))?;
        let page = Page::new();
        page.take(&update)?;
        Ok(page)
    }

    async fn edit(
        &self,
        incident: &str,
        update: &[u8],
        editor: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        let project = self.project.to_string();
        self.store
            .apply_update(&project, incident, update, editor)
            .await
    }

    /// The document's row, as Node reads it: none in memory.
    async fn row(&self, incident: &str) -> Result<Option<Value>, Box<dyn std::error::Error>> {
        let Some(pool) = &self.pool else {
            return Ok(None);
        };
        let row: Option<Value> = sqlx::query_scalar(
            r#"SELECT row_to_json(d) FROM "IncidentPostmortemDocument" d WHERE "incidentId" = $1"#,
        )
        .bind(Uuid::parse_str(incident)?)
        .fetch_optional(pool)
        .await?;
        Ok(Some(row.unwrap_or(Value::Null)))
    }

    /// The edits waiting in the document's log: none known in memory.
    async fn log(&self, incident: &str) -> Result<Option<Vec<Value>>, Box<dyn std::error::Error>> {
        let Some(pool) = &self.pool else {
            return Ok(None);
        };
        let rows: Vec<Value> = sqlx::query_scalar(
            r#"SELECT row_to_json(e) FROM "IncidentPostmortemDocumentEdit" e WHERE "incidentId" = $1"#,
        )
        .bind(Uuid::parse_str(incident)?)
        .fetch_all(pool)
        .await?;
        Ok(Some(rows))
    }

    /// Waits until the document's log is folded into its state.
    async fn until_folded(&self, incident: &str) -> TestResult {
        for _ in 0..500 {
            match self.row(incident).await? {
                Some(row) if row["pendingEditCount"] != json!(0) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                _ => return Ok(()),
            }
        }
        Err("the log was not folded".into())
    }
}

/// A page holding a document, as the dashboard's editor holds one.
struct Page {
    doc: Doc,
}

impl Page {
    fn new() -> Self {
        Self { doc: Doc::new() }
    }

    fn take(&self, update: &[u8]) -> TestResult {
        self.doc
            .transact_mut()
            .apply_update(Update::decode_v1(update)?)?;
        Ok(())
    }

    fn state_vector(&self) -> Vec<u8> {
        self.doc.transact().state_vector().encode_v1()
    }

    /// The document, as its editor's XML.
    fn xml(&self) -> String {
        let fragment = self
            .doc
            .get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let txn = self.doc.transact();
        fragment.get_string(&txn)
    }

    /// Writes `text` at the end of the document's last block: the edit.
    fn write(&self, text: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let before = self.doc.transact().state_vector();
        let fragment = self
            .doc
            .get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = self.doc.transact_mut();
        let last = fragment.len(&txn).checked_sub(1).ok_or("no block")?;
        let Some(XmlOut::Element(block)) = fragment.get(&txn, last) else {
            return Err("the last block is no element".into());
        };
        match block.get(&txn, 0) {
            Some(XmlOut::Text(written)) => {
                let end = written.len(&txn);
                written.insert(&mut txn, end, text);
            }
            _ => {
                block.insert(&mut txn, 0, XmlTextPrelim::new(text));
            }
        }
        drop(txn);
        Ok(self.doc.transact().encode_state_as_update_v1(&before))
    }

    /// Puts `levels` quotes in each other into the innermost element of the document's last
    /// block: the edit.
    fn nest_quotes(&self, levels: usize) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let before = self.doc.transact().state_vector();
        let fragment = self
            .doc
            .get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = self.doc.transact_mut();
        let last = fragment.len(&txn).checked_sub(1).ok_or("no block")?;
        let Some(XmlOut::Element(mut innermost)) = fragment.get(&txn, last) else {
            return Err("the last block is no element".into());
        };
        while let Some(XmlOut::Element(inner)) = innermost.get(&txn, 0) {
            innermost = inner;
        }
        for _ in 0..levels {
            let quote = XmlElementPrelim::empty(node_type::BLOCKQUOTE);
            innermost = innermost.insert(&mut txn, 0, quote);
        }
        drop(txn);
        Ok(self.doc.transact().encode_state_as_update_v1(&before))
    }

    /// Deletes every block of the document: the edit.
    fn clear(&self) -> Vec<u8> {
        let before = self.doc.transact().state_vector();
        let fragment = self
            .doc
            .get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = self.doc.transact_mut();
        let blocks = fragment.len(&txn);
        fragment.remove_range(&mut txn, 0, blocks);
        drop(txn);
        self.doc.transact().encode_state_as_update_v1(&before)
    }

    /// Appends a paragraph mentioning `mentioned_id` with `label` and `prefix`, returning the edit.
    fn append_mention_paragraph(&self, prefix: &str, mentioned_id: &str, label: &str) -> Vec<u8> {
        let before = self.doc.transact().state_vector();
        let mut doc = ydoc_to_document(&self.doc);
        let mut mention_attrs = Map::new();
        mention_attrs.insert("id".to_string(), json!(mentioned_id));
        mention_attrs.insert("label".to_string(), json!(label));
        doc.content.push(DocumentNode::with_content(
            node_type::PARAGRAPH,
            vec![
                create_text_node(prefix, Vec::new()),
                DocumentNode::with_attrs_and_content(node_type::MENTION, mention_attrs, Vec::new()),
            ],
        ));
        apply_document_to_y_fragment(&self.doc, &doc);
        self.doc.transact().encode_state_as_update_v1(&before)
    }

    /// Replaces the document's Markdown, returning the incremental Yjs update.
    fn apply_markdown(&self, markdown: &str) -> Vec<u8> {
        let before = self.doc.transact().state_vector();
        apply_markdown_to_ydoc(&self.doc, markdown);
        self.doc.transact().encode_state_as_update_v1(&before)
    }

    fn markdown(&self) -> String {
        ydoc_to_markdown(&self.doc)
    }
}

/// The document an update makes, as its editor's XML.
fn xml_of(update: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
    let page = Page::new();
    page.take(update)?;
    Ok(page.xml())
}

/// Whether an update brings anything: content, or a deletion.
fn brings_anything(update: &[u8]) -> Result<bool, Box<dyn std::error::Error>> {
    let read = Update::decode_v1(update)?;
    Ok(!read.insertions(true).is_empty() || !read.delete_set().is_empty())
}

async fn an_empty_note_s_postmortem_is_made_once_as_node_makes_it(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    for note in ["", " \n "] {
        let incident = documents.incident(note).await?;
        // Two pages opening it first at once open the same document.
        let (first, second) = tokio::join!(
            documents.open(&incident, &[]),
            documents.open(&incident, &[])
        );
        let (update, state_vector) = first?.map_err(|r| format!("{r:?}"))?;
        assert_eq!(second?.map_err(|r| format!("{r:?}"))?.1, state_vector);
        // One empty paragraph, as Node makes the document of an empty note.
        assert_eq!(xml_of(&update)?, xml_of(&STANDARD.decode(NODE_SEED)?)?);
        assert_eq!(xml_of(&update)?, "<paragraph></paragraph>");
        // A page holding it is handed nothing more.
        let (again, _) = documents
            .open(&incident, &state_vector)
            .await?
            .map_err(|r| format!("{r:?}"))?;
        assert!(!brings_anything(&again)?);

        if let Some(row) = documents.row(&incident).await? {
            assert_eq!(row["projectId"], json!(world.project.to_string()));
            assert_eq!(row["writtenMarkdown"], json!(note));
            assert_eq!(row["isWriteBackPending"], json!(false));
            assert_eq!(row["mentionedUserIds"], json!([]));
            assert_eq!(row["version"], json!(1));
            assert_eq!(row["pendingEditCount"], json!(0));
            assert_eq!(row["editingStartedAt"], Value::Null);
            let state = STANDARD.decode(row["state"].as_str().ok_or("a state")?)?;
            assert_eq!(state, update);
        }
    }
    Ok(())
}

async fn an_edit_is_kept_and_handed_to_whoever_opens_the_postmortem(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident("").await?;
    let writer = documents.page(&incident).await?;
    let reader = documents.page(&incident).await?;
    let before = reader.state_vector();
    let (someone, someone_else) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());

    let edit = writer.write("The database ran out of connections.")?;
    assert_eq!(
        documents.edit(&incident, &edit, Some(&someone)).await,
        Ok(true)
    );
    let written = "<paragraph>The database ran out of connections.</paragraph>";
    assert_eq!(documents.page(&incident).await?.xml(), written);
    // A page holding the document as it was is handed the edit.
    let (lacking, state_vector) = documents
        .open(&incident, &before)
        .await?
        .map_err(|r| format!("{r:?}"))?;
    reader.take(&lacking)?;
    assert_eq!(reader.xml(), written);
    assert_eq!(
        StateVector::decode_v1(&state_vector)?,
        reader.doc.transact().state_vector()
    );

    if let (Some(row), Some(log)) = (
        documents.row(&incident).await?,
        documents.log(&incident).await?,
    ) {
        assert_eq!(row["isWriteBackPending"], json!(true));
        assert_eq!(row["lastEditedByUserId"], json!(someone));
        assert_eq!(row["editingUserIds"], json!([someone]));
        assert_eq!(row["editingStartedMarkdown"], json!(""));
        assert_ne!(row["editingStartedAt"], Value::Null);
        assert_ne!(row["lastEditedAt"], Value::Null);
        assert_eq!(row["mentionedByUserIds"], Value::Null);
        assert_eq!(row["pendingEditCount"], json!(1));
        assert_eq!(row["pendingEditBytes"], json!(edit.len()));
        assert_eq!(row["version"], json!(2));
        assert_eq!(log.len(), 1);
        assert_eq!(log[0]["projectId"], json!(world.project.to_string()));
        assert_eq!(log[0]["version"], json!(1));
    }

    // Each editor is named once; an edit without one names nobody.
    for (text, editor) in [
        (" Pools were raised.", Some(&someone_else)),
        (" Alerts were added.", Some(&someone)),
        (" Nobody named.", None),
    ] {
        let edit = writer.write(text)?;
        assert_eq!(
            documents
                .edit(&incident, &edit, editor.map(String::as_str))
                .await,
            Ok(true)
        );
    }
    assert_eq!(
        documents.page(&incident).await?.xml(),
        "<paragraph>The database ran out of connections. Pools were raised. Alerts were added. Nobody named.</paragraph>"
    );
    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(row["editingUserIds"], json!([someone, someone_else]));
        assert_eq!(row["lastEditedByUserId"], json!(someone));
        assert_eq!(row["pendingEditCount"], json!(4));
    }
    Ok(())
}

async fn an_edit_that_brings_nothing_is_no_edit(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident("").await?;
    let page = documents.page(&incident).await?;
    let someone = Uuid::new_v4().to_string();

    assert_eq!(
        documents.edit(&incident, &[0, 0], Some(&someone)).await,
        Ok(false)
    );
    if let (Some(row), Some(log)) = (
        documents.row(&incident).await?,
        documents.log(&incident).await?,
    ) {
        assert_eq!(row["isWriteBackPending"], json!(false));
        assert_eq!(row["editingUserIds"], Value::Null);
        assert!(log.is_empty());
    }

    // Deleting is an edit.
    assert_eq!(
        documents
            .edit(&incident, &page.clear(), Some(&someone))
            .await,
        Ok(true)
    );
    assert_eq!(documents.page(&incident).await?.xml(), "");
    Ok(())
}

async fn an_edit_that_cannot_be_kept_is_refused_as_node_refuses_it(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits {
        max_update_bytes: 64,
        ..PostmortemDocumentLimits::default()
    });
    let incident = documents.incident("").await?;
    let page = Page::new();
    page.take(&STANDARD.decode(NODE_SEED)?)?;
    let edit = page.write("Early.")?;

    // Nobody opened it: there is no document to keep the edit in.
    assert_eq!(
        documents.edit(&incident, &edit, None).await,
        Err(PostmortemDocumentRefusal::NotJoined)
    );
    let _ = documents.page(&incident).await?;
    // No Yjs update.
    assert_eq!(
        documents.edit(&incident, b"edit-bytes", None).await,
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );
    // Too large an edit.
    let large = page.write(&"x".repeat(100))?;
    assert_eq!(
        documents.edit(&incident, &large, None).await,
        Err(PostmortemDocumentRefusal::TooLarge)
    );
    assert_eq!(
        documents.page(&incident).await?.xml(),
        "<paragraph></paragraph>"
    );
    Ok(())
}

async fn a_postmortem_grows_only_as_large_as_it_may(world: &World) -> TestResult {
    let seed = empty_note_document().len();
    let line = "A line of the postmortem, written again and again.";
    let page = Page::new();
    page.take(&empty_note_document())?;
    let edit_size = page.write(line)?.len();
    // Room for the document with two such edits waiting in its log, not three.
    let documents = world.documents(PostmortemDocumentLimits {
        max_document_bytes: seed + 3 + edit_size * 5 / 2,
        ..PostmortemDocumentLimits::default()
    });
    // An edit larger than the document may be, with nothing waiting to fold.
    let first = documents.incident("").await?;
    let page = documents.page(&first).await?;
    let large = page.write(&line.repeat(5))?;
    assert_eq!(
        documents.edit(&first, &large, None).await,
        Err(PostmortemDocumentRefusal::TooLarge)
    );

    let incident = documents.incident("").await?;
    let page = documents.page(&incident).await?;

    // The same edit, sent again: kept, though it brings nothing the document lacks.
    let edit = page.write(line)?;
    assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));
    assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));
    // Not kept at first: the log is folded, and holds the edit once, so this one fits.
    assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));
    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(row["pendingEditCount"], json!(1));
    }

    // Edits that make it larger fit until it is too large, folded or not.
    let mut refused = None;
    for _ in 0..10 {
        let edit = page.write(line)?;
        if let Err(refusal) = documents.edit(&incident, &edit, None).await {
            refused = Some(refusal);
            break;
        }
    }
    assert_eq!(refused, Some(PostmortemDocumentRefusal::TooLarge));
    // The fold is kept though the edit was refused; what was kept is all there.
    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(row["pendingEditCount"], json!(0));
    }
    let kept = documents.page(&incident).await?.xml();
    assert!(
        kept.starts_with(&format!("<paragraph>{line}{line}")),
        "{kept}"
    );
    Ok(())
}

async fn a_long_log_is_folded_into_the_state(world: &World) -> TestResult {
    for limits in [
        PostmortemDocumentLimits {
            fold_edits: 3,
            ..PostmortemDocumentLimits::default()
        },
        PostmortemDocumentLimits {
            fold_bytes: 1,
            ..PostmortemDocumentLimits::default()
        },
    ] {
        let documents = world.documents(limits);
        let incident = documents.incident("").await?;
        let page = documents.page(&incident).await?;
        for text in ["One.", " Two.", " Three."] {
            let edit = page.write(text)?;
            assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));
        }
        documents.until_folded(&incident).await?;
        if let (Some(row), Some(log)) = (
            documents.row(&incident).await?,
            documents.log(&incident).await?,
        ) {
            assert!(log.is_empty(), "{log:?}");
            assert_eq!(row["pendingEditBytes"], json!(0));
            let state = STANDARD.decode(row["state"].as_str().ok_or("a state")?)?;
            assert_eq!(xml_of(&state)?, "<paragraph>One. Two. Three.</paragraph>");
        }
        assert_eq!(
            documents.page(&incident).await?.xml(),
            "<paragraph>One. Two. Three.</paragraph>"
        );
    }
    Ok(())
}

async fn a_postmortem_of_an_incident_that_is_gone_is_not_opened(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let deleted = documents.incident_of("", true).await?;
    assert_eq!(
        documents.open(&deleted, &[]).await?,
        Err(PostmortemDocumentRefusal::NotAuthorized)
    );
    if let Some(row) = documents.row(&deleted).await? {
        assert_eq!(row, Value::Null);
    }
    // Never there at all.
    if documents.pool.is_some() {
        assert_eq!(
            documents.open(&Uuid::new_v4().to_string(), &[]).await?,
            Err(PostmortemDocumentRefusal::NotAuthorized)
        );
    }
    Ok(())
}

async fn a_note_written_before_the_postmortem_opened_opens_as_node_makes_it(
    world: &World,
) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident(NODE_NOTE).await?;
    // Two concurrent first opens of a non-empty note initialize it once and agree on the state (#14115).
    let (first, second) = tokio::join!(
        documents.open(&incident, &[]),
        documents.open(&incident, &[])
    );
    let (update, state_vector) = first?.map_err(|r| format!("{r:?}"))?;
    assert_eq!(second?.map_err(|r| format!("{r:?}"))?.1, state_vector);
    assert_eq!(xml_of(&update)?, NODE_STATE_XML);

    let page = Page::new();
    page.take(&update)?;
    assert_eq!(page.markdown(), NODE_NOTE);

    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(row["writtenMarkdown"], json!(NODE_NOTE));
        assert_eq!(row["isWriteBackPending"], json!(false));
        assert_eq!(row["version"], json!(1));
    }
    Ok(())
}

async fn an_external_note_written_elsewhere_is_merged_on_open_keeping_unsaved_edits(
    world: &World,
) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let initial = "## Summary\n\nDisk filled up.\n\n## Impact\n\nPending.";
    let incident = documents.incident(initial).await?;
    let page = documents.page(&incident).await?;
    let alice = Uuid::new_v4().to_string();

    // Unsaved collaborative edit changes Summary.
    let edit =
        page.apply_markdown("## Summary\n\nDisk filled up at 09:12.\n\n## Impact\n\nPending.");
    assert_eq!(
        documents.edit(&incident, &edit, Some(&alice)).await,
        Ok(true)
    );

    // Meanwhile an API / template / AI write changes Impact externally.
    let external = "## Summary\n\nDisk filled up.\n\n## Impact\n\nCheckouts failed for 20 minutes.";
    documents.update_incident_note(&incident, external).await?;

    // Next open merges three ways, keeping BOTH our unsaved edit and their external edit (#14115).
    let opened = documents
        .open_for_page(&incident, &[])
        .await?
        .map_err(|r| format!("{r:?}"))?;
    assert!(
        opened.merged_update.is_some(),
        "external note change must emit a merged_update for existing room peers"
    );
    let reopened = Page::new();
    reopened.take(&STANDARD.decode(&opened.update)?)?;
    assert_eq!(
        reopened.markdown(),
        "## Summary\n\nDisk filled up at 09:12.\n\n## Impact\n\nCheckouts failed for 20 minutes."
    );

    if let (Some(row), Some(log)) = (
        documents.row(&incident).await?,
        documents.log(&incident).await?,
    ) {
        assert_eq!(row["writtenMarkdown"], json!(external));
        assert_eq!(row["pendingEditCount"], json!(0));
        assert!(log.is_empty());
        // editingStartedMarkdown was rebased to include the external Impact change.
        assert_eq!(row["editingStartedMarkdown"], json!(external));
    }
    Ok(())
}

async fn an_edit_records_who_mentioned_whom_first_in_the_session(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident("## Summary\n\nShared.").await?;
    let page = documents.page(&incident).await?;
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();
    let carol = Uuid::new_v4().to_string();
    let dave = Uuid::new_v4().to_string();

    // Alice mentions Carol first.
    let edit1 = page.append_mention_paragraph("Owner: ", &carol, "Carol");
    assert_eq!(
        documents.edit(&incident, &edit1, Some(&alice)).await,
        Ok(true)
    );

    // Bob mentions Carol again AND Dave: Carol stays attributed to Alice; Dave to Bob (#14116).
    let edit2 = page.append_mention_paragraph("Also: ", &carol, "Carol");
    assert_eq!(
        documents.edit(&incident, &edit2, Some(&bob)).await,
        Ok(true)
    );
    let edit3 = page.append_mention_paragraph("Review: ", &dave, "Dave");
    assert_eq!(
        documents.edit(&incident, &edit3, Some(&bob)).await,
        Ok(true)
    );

    // Follow-up plain edit by Bob preserves mentionedByUserIds.
    let edit4 = page.write(" Done.")?;
    assert_eq!(
        documents.edit(&incident, &edit4, Some(&bob)).await,
        Ok(true)
    );

    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(
            row["mentionedByUserIds"],
            json!({
                carol.to_ascii_lowercase(): alice.to_ascii_lowercase(),
                dave.to_ascii_lowercase(): bob.to_ascii_lowercase(),
            })
        );
    }
    if let Some(memory) = &documents.memory {
        let map = memory.mentioned_by_user_ids(&incident);
        assert_eq!(
            map.get(&carol.to_ascii_lowercase()),
            Some(&alice.to_ascii_lowercase())
        );
        assert_eq!(
            map.get(&dave.to_ascii_lowercase()),
            Some(&bob.to_ascii_lowercase())
        );
    }
    Ok(())
}

async fn a_rejoining_page_sending_known_state_is_not_marked_changed(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident("Line one.\n\nLine two.").await?;
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();

    // First edit deletes "Line two." and writes back so the document holds deletions cleanly.
    let writer = documents.page(&incident).await?;
    let del_edit = writer.apply_markdown("Line one.");
    assert_eq!(
        documents.edit(&incident, &del_edit, Some(&alice)).await,
        Ok(true)
    );
    let wb = documents
        .store
        .write_back(&incident)
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert!(wb.is_note_written);

    // Page rejoins and receives the server's `known` state (#14117).
    let opened = documents
        .open_for_page(&incident, &[])
        .await?
        .map_err(|r| format!("{r:?}"))?;
    let known = opened.known.ok_or("expected known state on open")?;
    let rejoined = Page::new();
    rejoined.take(&STANDARD.decode(&opened.update)?)?;

    // Page sends back its diff against server SV (non-empty because deletions travel in Yjs).
    let server_sv = StateVector::decode_v1(&STANDARD.decode(&opened.state_vector)?)?;
    let echo = rejoined
        .doc
        .transact()
        .encode_state_as_update_v1(&server_sv);
    assert!(echo.len() > 2);

    assert_eq!(
        documents
            .edit_with_known(&incident, &echo, Some(&bob), Some(&known))
            .await,
        Ok(false)
    );
    if let (Some(row), Some(log)) = (
        documents.row(&incident).await?,
        documents.log(&incident).await?,
    ) {
        assert_eq!(row["isWriteBackPending"], json!(false));
        assert!(log.is_empty());
    }
    if let Some(memory) = &documents.memory {
        assert!(!memory.is_write_back_pending(&incident));
    }

    // Concurrent case: writer adds text after rejoined opened, rejoined receives it and echoes it
    // back with its stale `known` -> `is_held_by_document` catches it and still returns Ok(false).
    let concurrent_edit = writer.write(" Added.")?;
    assert_eq!(
        documents
            .edit(&incident, &concurrent_edit, Some(&alice))
            .await,
        Ok(true)
    );
    let _ = documents
        .store
        .write_back(&incident)
        .await
        .map_err(|r| format!("{r:?}"))?;
    rejoined.take(&concurrent_edit)?;
    assert_eq!(
        documents
            .edit_with_known(&incident, &concurrent_edit, Some(&bob), Some(&known))
            .await,
        Ok(false)
    );
    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(row["isWriteBackPending"], json!(false));
    }

    // Genuine new edit by rejoined page IS kept.
    let real_edit = rejoined.write(" Real change.")?;
    assert_eq!(
        documents
            .edit_with_known(&incident, &real_edit, Some(&bob), Some(&known))
            .await,
        Ok(true)
    );
    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(row["isWriteBackPending"], json!(true));
    }
    Ok(())
}

async fn write_back_folds_edits_updates_incident_note_and_merges_external_edits(
    world: &World,
) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents
        .incident("## Summary\n\nInitial.\n\n## Next\n\nTodo.")
        .await?;
    let page_a = documents.page(&incident).await?;
    let page_b = documents.page(&incident).await?;
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();

    // Two editors make concurrent edits.
    let edit_a =
        page_a.apply_markdown("## Summary\n\nInitial updated by Alice.\n\n## Next\n\nTodo.");
    assert_eq!(
        documents.edit(&incident, &edit_a, Some(&alice)).await,
        Ok(true)
    );
    page_b.take(&edit_a)?;
    let edit_b = page_b.write(" Checked by Bob.")?;
    assert_eq!(
        documents.edit(&incident, &edit_b, Some(&bob)).await,
        Ok(true)
    );

    // Before write-back, Incident.postmortemNote still holds the initial note.
    assert_eq!(
        documents.read_incident_note(&incident).await?,
        "## Summary\n\nInitial.\n\n## Next\n\nTodo."
    );

    // Run write_back (#14118, #14085).
    let wb = documents
        .store
        .write_back(&incident)
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert!(wb.is_note_written);
    assert!(wb.merged_update.is_none());
    let expected = "## Summary\n\nInitial updated by Alice.\n\n## Next\n\nTodo. Checked by Bob.";
    assert_eq!(wb.markdown.as_deref(), Some(expected));
    assert_eq!(documents.read_incident_note(&incident).await?, expected);

    if let (Some(row), Some(log)) = (
        documents.row(&incident).await?,
        documents.log(&incident).await?,
    ) {
        assert_eq!(row["isWriteBackPending"], json!(false));
        assert_eq!(row["writtenMarkdown"], json!(expected));
        assert_eq!(row["pendingEditCount"], json!(0));
        assert_eq!(row["pendingEditBytes"], json!(0));
        assert!(log.is_empty());
    }

    // Second write_back with no new edits is an idempotent no-op.
    let noop = documents
        .store
        .write_back(&incident)
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert!(!noop.is_note_written);

    // External note written concurrently with a local edit is merged during write_back.
    let edit_c = page_b.apply_markdown(
        "## Summary\n\nInitial updated by Alice twice.\n\n## Next\n\nTodo. Checked by Bob.",
    );
    assert_eq!(
        documents.edit(&incident, &edit_c, Some(&alice)).await,
        Ok(true)
    );
    documents
        .update_incident_note(
            &incident,
            "## Summary\n\nInitial updated by Alice.\n\n## Next\n\nTodo. Checked by Bob.\n\n## Follow-up\n\nFrom API.",
        )
        .await?;

    let merged_wb = documents
        .store
        .write_back(&incident)
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert!(merged_wb.is_note_written);
    assert!(merged_wb.merged_update.is_some());
    let final_note = documents.read_incident_note(&incident).await?;
    assert!(
        final_note.contains("Initial updated by Alice twice."),
        "{final_note}"
    );
    assert!(final_note.contains("## Follow-up"), "{final_note}");
    assert!(final_note.contains("From API."), "{final_note}");
    Ok(())
}

async fn settle_closes_idle_session_creates_version_feed_and_mention_dispatches(
    world: &World,
) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident("## Summary\n\nStart.").await?;
    let page = documents.page(&incident).await?;
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();
    let carol = Uuid::new_v4().to_string();

    // Alice mentions Carol; Bob edits after Alice.
    let edit1 = page.append_mention_paragraph("Please review ", &carol, "Carol");
    assert_eq!(
        documents.edit(&incident, &edit1, Some(&alice)).await,
        Ok(true)
    );
    let edit2 = page.write(" asap.")?;
    assert_eq!(
        documents.edit(&incident, &edit2, Some(&bob)).await,
        Ok(true)
    );

    // Settling BEFORE idle timeout writes back, but keeps the editing session open.
    let early = documents
        .store
        .settle(&incident, Utc::now() - ChronoDuration::minutes(2))
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert!(early.write_back.is_note_written);
    assert!(early.closed_session.is_none());
    assert!(documents.versions(&incident).await?.is_empty());
    assert!(documents.feed_items(&incident).await?.is_empty());

    // Once idle time has elapsed, settle closes the session and emits version + feed + mentions.
    documents
        .rewind_last_edited_at(&incident, Utc::now() - ChronoDuration::minutes(5))
        .await?;
    let settled = documents
        .store
        .settle(&incident, Utc::now() - ChronoDuration::minutes(2))
        .await
        .map_err(|r| format!("{r:?}"))?;
    let closed = settled.closed_session.ok_or("expected closed session")?;
    assert_eq!(closed.editor_user_ids, vec![alice.clone(), bob.clone()]);
    assert_eq!(closed.last_edited_by_user_id.as_deref(), Some(bob.as_str()));
    assert!(settled.version_id.is_some());
    assert!(settled.feed_id.is_some());

    // Mention notification credits Alice (who inserted @Carol), NOT Bob (who edited last)!
    assert_eq!(settled.mention_groups.len(), 1);
    assert_eq!(
        settled.mention_groups[0].mentioned_by_user_id.as_deref(),
        Some(alice.as_str())
    );
    assert_eq!(settled.mention_groups[0].user_ids, vec![carol.clone()]);
    assert!(settled.mention_groups[0].context_text.contains("@Carol"));
    assert_eq!(documents.notifier.dispatches().len(), 1);

    // Version & feed persisted.
    let versions = documents.versions(&incident).await?;
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0]["kind"], json!("EditingSession"));
    assert_eq!(versions[0]["editorUserIds"], json!([alice, bob]));
    assert_eq!(versions[0]["createdByUserId"], json!(bob));

    let feed = documents.feed_items(&incident).await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0]["incidentFeedEventType"], json!("PostmortemNote"));
    assert!(feed[0]["feedInfoInMarkdown"]
        .as_str()
        .is_some_and(|s| s.contains("Postmortem Note updated")));

    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(row["editingStartedAt"], Value::Null);
        assert_eq!(row["editingStartedMarkdown"], Value::Null);
        assert_eq!(row["editingUserIds"], Value::Null);
        assert_eq!(row["mentionedByUserIds"], Value::Null);
        assert_eq!(row["mentionedUserIds"], json!([carol]));
    }

    // A second session that changes nothing back to where it started creates NO version/feed and
    // does NOT re-notify Carol.
    let before_noop_md = page.markdown();
    let temp = page.write(" temp")?;
    assert_eq!(documents.edit(&incident, &temp, Some(&bob)).await, Ok(true));
    let undo = page.apply_markdown(&before_noop_md);
    assert_eq!(documents.edit(&incident, &undo, Some(&bob)).await, Ok(true));
    documents
        .rewind_last_edited_at(&incident, Utc::now() - ChronoDuration::minutes(5))
        .await?;
    let second = documents
        .store
        .settle(&incident, Utc::now() - ChronoDuration::minutes(2))
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert!(second.closed_session.is_some());
    assert!(second.version_id.is_none());
    assert!(second.feed_id.is_none());
    assert!(second.mention_groups.is_empty());
    assert_eq!(documents.versions(&incident).await?.len(), 1);
    assert_eq!(documents.feed_items(&incident).await?.len(), 1);

    // Clearing the postmortem note writes a "Postmortem Note cleared" feed entry and empty version.
    let cleared = page.clear();
    assert_eq!(
        documents.edit(&incident, &cleared, Some(&alice)).await,
        Ok(true)
    );
    documents
        .rewind_last_edited_at(&incident, Utc::now() - ChronoDuration::minutes(5))
        .await?;
    let cleared_settled = documents
        .store
        .settle(&incident, Utc::now() - ChronoDuration::minutes(2))
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert!(cleared_settled.write_back.is_note_written);
    assert_eq!(documents.read_incident_note(&incident).await?, "");
    let feed_after_clear = documents.feed_items(&incident).await?;
    assert_eq!(feed_after_clear.len(), 2);
    assert!(feed_after_clear[1]["feedInfoInMarkdown"]
        .as_str()
        .is_some_and(|s| s.contains("Postmortem Note cleared")));
    Ok(())
}

async fn settle_due_documents_sweeps_pending_and_idle_documents(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let overdue_wb = documents.incident("Old.").await?;
    let fresh = documents.incident("Fresh.").await?;
    let alice = Uuid::new_v4().to_string();

    let p1 = documents.page(&overdue_wb).await?;
    let e1 = p1.write(" Updated.")?;
    assert_eq!(
        documents.edit(&overdue_wb, &e1, Some(&alice)).await,
        Ok(true)
    );
    documents
        .rewind_last_edited_at(&overdue_wb, Utc::now() - ChronoDuration::minutes(5))
        .await?;

    let p2 = documents.page(&fresh).await?;
    let e2 = p2.write(" Typing.")?;
    assert_eq!(documents.edit(&fresh, &e2, Some(&alice)).await, Ok(true));

    let now = Utc::now();
    let results = documents
        .store
        .settle_due_documents(
            now - ChronoDuration::seconds(20),
            now - ChronoDuration::minutes(2),
            200,
        )
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert!(
        results
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&overdue_wb)),
        "overdue document must be settled"
    );
    assert!(
        !results
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&fresh)),
        "freshly edited document must not be swept early"
    );
    assert_eq!(
        documents.read_incident_note(&overdue_wb).await?,
        "Old. Updated."
    );
    assert_eq!(documents.read_incident_note(&fresh).await?, "Fresh.");
    Ok(())
}

async fn a_page_is_handed_what_it_lacks(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident("").await?;
    let page = documents.page(&incident).await?;
    let edit = page.write("Seen by the page.")?;
    assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));
    let (whole, _) = documents
        .open(&incident, &[])
        .await?
        .map_err(|r| format!("{r:?}"))?;
    // A state vector that does not read: the page gets all of it.
    let (unread, _) = documents
        .open(&incident, &[0xff, 0xff, 0xff])
        .await?
        .map_err(|r| format!("{r:?}"))?;
    assert_eq!(unread, whole);
    // Holding all of it, a page gets nothing.
    let (nothing, _) = documents
        .open(&incident, &page.state_vector())
        .await?
        .map_err(|r| format!("{r:?}"))?;
    assert!(!brings_anything(&nothing)?);
    Ok(())
}

async fn the_rows_node_writes_are_read_and_written_alike(world: &World) -> TestResult {
    let Some(pool) = &world.pool else {
        return Ok(());
    };
    let node_state = STANDARD.decode(NODE_STATE)?;
    let node_edit = STANDARD.decode(NODE_EDIT)?;
    let documents = world.documents(PostmortemDocumentLimits {
        max_document_bytes: node_state.len().div_ceil(3) * 3 + node_edit.len() + 10,
        ..PostmortemDocumentLimits::default()
    });
    let incident = documents.incident(NODE_NOTE).await?;
    let id = Uuid::parse_str(&incident)?;
    let someone = Uuid::new_v4();

    // Node opened the postmortem, and a page's edit was kept, by Node's statements.
    sqlx::query(INSERT_DOCUMENT)
        .bind(world.project)
        .bind(id)
        .bind(NODE_STATE)
        .bind(NODE_NOTE)
        .execute(pool)
        .await?;
    sqlx::query(ADD_EDIT)
        .bind(id)
        .bind(someone)
        .bind(json!([someone.to_string()]).to_string())
        .bind(i32::try_from(node_edit.len())?)
        .bind(i32::try_from(MAX_POSTMORTEM_DOCUMENT_BYTES)?)
        .bind(&node_edit)
        .bind(None::<String>)
        .execute(pool)
        .await?;

    // Read here as Node reads it.
    let page = documents.page(&incident).await?;
    assert_eq!(page.xml(), NODE_EDITED_XML);
    assert_eq!(xml_of(&node_state)?, NODE_STATE_XML);

    // An edit that does not fit has the log folded here: the state as Node reads it.
    let edit = page.write(" Written in Rust.")?;
    assert_eq!(
        documents.edit(&incident, &edit, None).await,
        Err(PostmortemDocumentRefusal::TooLarge)
    );
    let row = documents.row(&incident).await?.ok_or("a row")?;
    assert_eq!(row["state"], json!(RUST_FOLDED_STATE));
    assert_eq!(row["pendingEditCount"], json!(0));
    assert_eq!(row["writtenMarkdown"], json!(NODE_NOTE));
    assert_eq!(row["editingUserIds"], json!([someone.to_string()]));
    assert_eq!(
        xml_of(&STANDARD.decode(RUST_FOLDED_STATE)?)?,
        NODE_EDITED_XML
    );
    Ok(())
}

#[test]
fn the_statements_target_postmortem_document_tables() {
    assert!(!NODE_STATEMENTS.is_empty());
    for statement in NODE_STATEMENTS {
        assert!(!statement.trim().is_empty());
        assert!(
            statement.contains("\"IncidentPostmortemDocument\"")
                || statement.contains("\"IncidentPostmortemDocumentEdit\""),
            "unexpected statement target: {statement}"
        );
    }
}

#[test]
fn a_document_s_limits_are_node_s() {
    assert_eq!(
        PostmortemDocumentLimits::default(),
        PostmortemDocumentLimits {
            max_update_bytes: 4 * 1024 * 1024,
            max_document_bytes: 16 * 1024 * 1024,
            fold_edits: 1000,
            fold_bytes: 2 * 1024 * 1024,
        }
    );
}

/// A page says how many entries its state vector has before it sends them. Room for this many
/// takes more than 250 MB.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_page_that_claims_far_more_than_it_sends_gets_all_of_the_document_and_costs_no_memory(
) -> TestResult {
    let two_hundred_million_and_none = [0x80, 0x84, 0xaf, 0x5f];
    let store = InMemoryPostmortemDocumentStore::default();
    let (project, incident) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let whole = store.open_document(&project, &incident, &[]).await;
    let before = ou_testkit::most_memory_kb()?;
    let handed = store
        .open_document(&project, &incident, &two_hundred_million_and_none)
        .await;
    assert!(whole.is_ok());
    assert_eq!(handed, whole);
    let taken = ou_testkit::most_memory_kb()? - before;
    assert!(taken < 100_000, "{taken} kB");
    Ok(())
}

/// Each edit puts a few quotes into the innermost one there is, until a document would nest
/// further than it can be read: that one is refused, and others are kept as before.
async fn elements_nested_further_with_every_edit_are_refused_in_the_end(
    world: &World,
) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident("").await?;
    let page = documents.page(&incident).await?;
    // The paragraph they are in, and nineteen times ten quotes.
    for _ in 0..19 {
        let edit = page.nest_quotes(10)?;
        assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));
    }
    let edit = page.nest_quotes(10)?;
    assert_eq!(
        documents.edit(&incident, &edit, None).await,
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );

    let page = documents.page(&incident).await?;
    let edit = page.apply_markdown("The disk was full.");
    assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));
    let written = documents
        .store
        .write_back(&incident)
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert_eq!(written.markdown.as_deref(), Some("The disk was full."));
    Ok(())
}

/// Only an element holds others. Yjs drops a paragraph that says it is in a text, and what says it
/// is beside that one, and pages go on without them: so does the store.
async fn a_paragraph_in_a_text_is_dropped_and_the_note_is_still_written(
    world: &World,
) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident("").await?;
    let page = documents.page(&incident).await?;
    let edit = page.write("The disk was full.")?;
    assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));

    // The items of page 90, written by hand: a paragraph in the first letter of `page`, which is
    // the item after its text, and beside it and the first block one that holds a text.
    let own = page.doc.client_id();
    let known = page.doc.transact().state_vector();
    let mut others = known.iter().filter(|(client, _)| **client != own);
    let (first_block, _) = others.next().ok_or("nobody made the first block")?;
    let mut paragraph = vec![TYPE_REFS_XML_ELEMENT];
    paragraph.write_string(node_type::PARAGRAPH);
    let mut words = Vec::new();
    words.write_string("No page shows this.");
    let mut by_hand = vec![1, 4, 90, 0];
    for (kind, named, content) in [
        (BLOCK_ITEM_TYPE_REF_NUMBER, vec![(own.get(), 1)], &paragraph),
        (
            BLOCK_ITEM_TYPE_REF_NUMBER | HAS_ORIGIN | HAS_RIGHT_ORIGIN,
            vec![(90, 0), (first_block.get(), 0)],
            &paragraph,
        ),
        (
            BLOCK_ITEM_TYPE_REF_NUMBER,
            vec![(90, 1)],
            &vec![TYPE_REFS_XML_TEXT],
        ),
        (BLOCK_ITEM_STRING_REF_NUMBER, vec![(90, 2)], &words),
    ] {
        by_hand.push(kind);
        if named.len() == 1 {
            // In it, not at the top.
            by_hand.push(0);
        }
        for (client, clock) in named {
            by_hand.write_var(client);
            by_hand.write_var(clock);
        }
        by_hand.extend(content);
    }
    by_hand.push(0);
    let edit = merge_updates_v1([by_hand, page.write(" It has room again.")?])?;
    assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));

    let mut note = "The disk was full. It has room again.".to_owned();
    for later in [" Nothing was lost.", " An alarm was added."] {
        let written = documents.store.write_back(&incident).await;
        let written = written.map_err(|refusal| format!("{refusal:?}"))?;
        assert_eq!(written.markdown.as_ref(), Some(&note));
        assert_eq!(documents.page(&incident).await?.markdown(), note);

        let edit = page.write(later)?;
        assert_eq!(documents.edit(&incident, &edit, None).await, Ok(true));
        note.push_str(later);
    }
    assert_eq!(documents.page(&incident).await?.markdown(), note);
    Ok(())
}

/// The last scenario over Node's tables: it leaves the database out of reach.
async fn a_document_that_cannot_be_read_is_a_failure(world: &World) -> TestResult {
    let Some(pool) = &world.pool else {
        return Ok(());
    };
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident(NODE_NOTE).await?;
    sqlx::query(INSERT_DOCUMENT)
        .bind(world.project)
        .bind(Uuid::parse_str(&incident)?)
        .bind("not base64")
        .bind(NODE_NOTE)
        .execute(pool)
        .await?;
    assert_eq!(
        documents.open(&incident, &[]).await?,
        Err(PostmortemDocumentRefusal::Failed)
    );

    let readable = documents.incident("").await?;
    let page = documents.page(&readable).await?;
    let edit = page.write("Never kept.")?;
    pool.close().await;
    assert_eq!(
        documents.open(&readable, &[]).await?,
        Err(PostmortemDocumentRefusal::Failed)
    );
    assert_eq!(
        documents.edit(&readable, &edit, None).await,
        Err(PostmortemDocumentRefusal::Failed)
    );
    Ok(())
}

/// A postmortem switched on to show on status pages shows once its note says something. When
/// that note is first written from the postmortem editor, its subscribers are told, as Node's
/// write-back (`IncidentService.updateOneById`) queued them: the notification goes back to
/// Pending once the document is settled (`PostmortemDocument:Settle`). Editing a postmortem
/// already shown, or one not switched on, tells nobody; a notification still on its way is left
/// to go.
#[tokio::test]
async fn a_postmortem_first_published_from_the_editor_queues_its_subscriber_notification(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new(Backend::Postgres).await?);
    let pool = world.pool.clone().ok_or("a database")?;
    let documents = world.documents(PostmortemDocumentLimits::default());
    const NOT_SHOWN: &str = "The postmortem has no note, so the status page does not show it. Skipping notifications to subscribers.";

    // (note, Publish on Status Page, where its notification stands)
    let cases = [
        ("", true, "Skipped"),
        ("", false, "Skipped"),
        ("Published already.", true, "Success"),
        ("", true, "Pending"),
    ];
    let mut incidents = Vec::new();
    for (note, show, status) in cases {
        let incident = documents.incident(note).await?;
        sqlx::query(
            r#"UPDATE "Incident" SET "showPostmortemOnStatusPage" = $2,
                      "subscriberNotificationStatusOnPostmortemPublished" = $3,
                      "subscriberNotificationStatusMessageOnPostmortemPublished" = $4
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&incident)?)
        .bind(show)
        .bind(status)
        .bind(NOT_SHOWN)
        .execute(&pool)
        .await?;
        let page = documents.page(&incident).await?;
        let edit = page.write(" Root cause: an expired certificate.")?;
        assert_eq!(
            documents
                .edit(&incident, &edit, Some(&Uuid::new_v4().to_string()))
                .await,
            Ok(true)
        );
        documents
            .rewind_last_edited_at(&incident, Utc::now() - ChronoDuration::minutes(5))
            .await?;
        incidents.push(incident);
    }

    let now = Utc::now();
    let settled = documents
        .store
        .settle_due_documents(
            now - ChronoDuration::seconds(20),
            now - ChronoDuration::minutes(2),
            200,
        )
        .await
        .map_err(|r| format!("{r:?}"))?;
    assert_eq!(settled.len(), incidents.len());

    let mut notifications = Vec::new();
    for incident in &incidents {
        let (status, message): (String, Option<String>) = sqlx::query_as(
            r#"SELECT "subscriberNotificationStatusOnPostmortemPublished",
                      "subscriberNotificationStatusMessageOnPostmortemPublished"
               FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(incident)?)
        .fetch_one(&pool)
        .await?;
        assert!(
            documents
                .read_incident_note(incident)
                .await?
                .contains("Root cause: an expired certificate."),
            "the note is written back"
        );
        notifications.push((status, message.unwrap_or_default()));
    }
    let queued = (
        "Pending".to_string(),
        "Postmortem published. Subscribers will be notified shortly.".to_string(),
    );
    assert_eq!(notifications[0], queued, "published by the editor");
    assert_eq!(
        notifications[1],
        ("Skipped".to_string(), NOT_SHOWN.to_string()),
        "not switched on: nothing to show"
    );
    assert_eq!(
        notifications[2],
        ("Success".to_string(), NOT_SHOWN.to_string()),
        "shown already: told once"
    );
    assert_eq!(
        notifications[3],
        ("Pending".to_string(), NOT_SHOWN.to_string()),
        "on its way already: left to go"
    );
    Ok(())
}

/// An editing session that nobody goes on with, in which Alice changed the postmortem and
/// mentioned Carol: the incident, Alice and Carol.
async fn an_idle_session_that_mentions_carol(
    documents: &Documents,
) -> Result<(String, String, String), Box<dyn std::error::Error>> {
    let (alice, carol) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let incident = documents.incident("The disk was full.").await?;
    let page = documents.page(&incident).await?;
    let edit = page.append_mention_paragraph("Please review ", &carol, "Carol");
    assert_eq!(
        documents.edit(&incident, &edit, Some(&alice)).await,
        Ok(true)
    );
    documents
        .rewind_last_edited_at(&incident, Utc::now() - ChronoDuration::minutes(5))
        .await?;
    Ok((incident, alice, carol))
}

/// One run of the job that settles what is left to settle: how many documents it settled.
async fn settle_due(
    store: &dyn PostmortemDocumentStore,
) -> Result<usize, Box<dyn std::error::Error>> {
    let now = Utc::now();
    let (write_back_before, idle_before) = (
        now - ChronoDuration::seconds(20),
        now - ChronoDuration::minutes(2),
    );
    let settled = store
        .settle_due_documents(write_back_before, idle_before, 200)
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    Ok(settled.len())
}

/// An editing session is closed together with its version, its line in the feed and whom it
/// mentioned. While one of them cannot be written it stays open, and a later run closes it with
/// each of them once (#17819).
#[tokio::test]
async fn a_session_is_closed_with_all_that_is_kept_of_it_or_stays_open() -> TestResult {
    let world = ou_testkit::or_skip!(World::new(Backend::Postgres).await?);
    let pool = world.pool.clone().ok_or("a database")?;
    let rename = |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        let pool = pool.clone();
        async move { sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await }
    };
    for table in [
        "IncidentPostmortemVersion",
        "IncidentFeed",
        "ou_postmortem_mentions",
    ] {
        let documents = world.documents(PostmortemDocumentLimits::default());
        let (incident, ..) = an_idle_session_that_mentions_carol(&documents).await?;
        rename(table, "NotThere").await?;
        let settled = settle_due(documents.store.as_ref()).await;
        rename("NotThere", table).await?;
        assert_eq!(settled?, 0, "{table}");
        let row = documents.row(&incident).await?.ok_or("its document")?;
        assert_ne!(row["editingStartedAt"], Value::Null, "{table}: still open");
        assert!(documents.versions(&incident).await?.is_empty(), "{table}");
        assert!(documents.feed_items(&incident).await?.is_empty(), "{table}");
        assert!(documents.notifier.dispatches().is_empty(), "{table}");

        for settled in [1, 0] {
            assert_eq!(settle_due(documents.store.as_ref()).await?, settled);
            let row = documents.row(&incident).await?.ok_or("its document")?;
            assert_eq!(row["editingStartedAt"], Value::Null, "{table}: closed");
            assert_eq!(documents.versions(&incident).await?.len(), 1, "{table}");
            assert_eq!(documents.feed_items(&incident).await?.len(), 1, "{table}");
            assert_eq!(documents.notifier.dispatches().len(), 1, "{table}");
        }
    }
    Ok(())
}

/// A server that stops right after it closed an editing session leaves whom the session
/// mentioned to the next run, on whichever server, and nobody is told twice (#17819).
#[tokio::test]
async fn whom_a_closed_session_mentioned_is_told_once_whichever_server_stops() -> TestResult {
    let world = ou_testkit::or_skip!(World::new(Backend::Postgres).await?);
    let pool = world.pool.clone().ok_or("a database")?;
    let documents = world.documents(PostmortemDocumentLimits::default());
    let (incident, alice, carol) = an_idle_session_that_mentions_carol(&documents).await?;
    let stopped = PgPostmortemDocumentStore::new(pool.clone());
    stopped
        .write_back(&incident)
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    let closed = stopped
        .close_editing_session(Uuid::parse_str(&incident)?, Utc::now())
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    assert!(closed.is_some());

    // What the messages say cannot be read now: nobody is told yet.
    documents.notifier.cannot_read.store(true, Ordering::SeqCst);
    assert_eq!(settle_due(documents.store.as_ref()).await?, 0);

    // Two servers have written the messages before either sends them.
    let meeting = Arc::new(Barrier::new(2));
    let server = || {
        let notifier = Arc::new(RecordingMentionNotifier {
            meeting: Some(Arc::clone(&meeting)),
            ..RecordingMentionNotifier::default()
        });
        let store =
            PgPostmortemDocumentStore::new(pool.clone()).with_mention_notifier(notifier.clone());
        (store, notifier)
    };
    let ((one, told_by_one), (other, told_by_other)) = (server(), server());
    let runs = tokio::join!(settle_due(&one), settle_due(&other));
    assert_eq!((runs.0?, runs.1?), (0, 0));
    let mut told = told_by_one.dispatches();
    told.extend(told_by_other.dispatches());
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].project_id, world.project.to_string());
    assert_eq!(told[0].incident_id, incident);
    assert_eq!(told[0].mentioned_by_user_id, Some(alice));
    assert_eq!(told[0].user_ids, [carol]);
    assert!(told[0].context_text.contains("@Carol"), "{told:?}");

    documents
        .notifier
        .cannot_read
        .store(false, Ordering::SeqCst);
    assert_eq!(settle_due(documents.store.as_ref()).await?, 0);
    assert!(documents.notifier.dispatches().is_empty(), "told already");
    Ok(())
}

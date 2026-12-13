//! The postmortem document stores, keeping documents as Node's `IncidentPostmortemDocumentService`
//! keeps them: in memory, and over Node's tables in a database of this file's own (skipped where
//! no PostgreSQL is set up for tests). Every scenario runs on both, and must pass on both. The
//! statements are Node's own; what Node writes is read here, and what is written here Node reads.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_realtime::postmortem::{ADD_EDIT, INSERT_DOCUMENT, NODE_STATEMENTS};
use ou_realtime::*;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
use yrs::updates::decoder::Decode as _;
use yrs::updates::encoder::Encode as _;
use yrs::{
    Doc, GetString as _, ReadTxn as _, StateVector, Text as _, Transact as _, Update,
    XmlFragment as _, XmlOut, XmlTextPrelim,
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
    a_note_written_before_the_postmortem_opened_is_left_to_node,
    a_page_is_handed_what_it_lacks,
    the_rows_node_writes_are_read_and_written_alike,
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
            sqlx::query(&format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'One', 'one', '#000000', 1)"#
            ))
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
        match &self.pool {
            None => {
                let memory = Arc::new(InMemoryPostmortemDocumentStore::with_limits(limits));
                Documents {
                    store: memory.clone(),
                    memory: Some(memory),
                    pool: None,
                    project: self.project,
                }
            }
            Some(pool) => Documents {
                store: Arc::new(PgPostmortemDocumentStore::new(pool.clone()).with_limits(limits)),
                memory: None,
                pool: Some(pool.clone()),
                project: self.project,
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

async fn a_note_written_before_the_postmortem_opened_is_left_to_node(world: &World) -> TestResult {
    let documents = world.documents(PostmortemDocumentLimits::default());
    let incident = documents.incident(NODE_NOTE).await?;
    // Its document is made from Markdown, which Node alone reads.
    assert_eq!(
        documents.open(&incident, &[]).await?,
        Err(PostmortemDocumentRefusal::Failed)
    );
    if let Some(row) = documents.row(&incident).await? {
        assert_eq!(row, Value::Null);
    }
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
fn the_statements_are_node_s() -> TestResult {
    let service = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/Common/Server/Services/IncidentPostmortemDocumentService.ts");
    let source = std::fs::read_to_string(service)?;
    let constant = |name: &str| -> Result<String, Box<dyn std::error::Error>> {
        let line = source
            .lines()
            .find(|line| line.starts_with(&format!("const {name}: string = ")))
            .ok_or(format!("no {name}"))?;
        let value = line
            .split_once(" = ")
            .ok_or("a value")?
            .1
            .trim_end_matches(';');
        Ok(value[1..value.len() - 1].to_string())
    };
    let written = source
        .replace("${TABLE}", &constant("TABLE")?)
        .replace("${EDIT_TABLE}", &constant("EDIT_TABLE")?)
        .replace("${ROW_COLUMNS}", &constant("ROW_COLUMNS")?);
    for statement in NODE_STATEMENTS {
        assert!(
            written.contains(&format!("`{statement}`")),
            "not Node's: {statement}"
        );
    }
    Ok(())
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

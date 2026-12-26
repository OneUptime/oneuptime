use super::*;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService, WriteSource};

// ============================================================================
// PostgreSQL
// ============================================================================

/// Makes the document of an incident the first time anyone opens it, unless it is there
/// already (`openDocument`).
pub const INSERT_DOCUMENT: &str = r#"INSERT INTO "IncidentPostmortemDocument" ("projectId", "incidentId", "state", "writtenMarkdown", "isWriteBackPending", "mentionedUserIds", "version") VALUES ($1, $2, $3, $4, false, '[]'::jsonb, 1) ON CONFLICT ("incidentId") DO NOTHING"#;

/// Reads the document's row, locked (`lockRow`).
pub const LOCK_DOCUMENT: &str = r#"SELECT "projectId", "incidentId", "state", "writtenMarkdown", "isWriteBackPending", "lastEditedAt", "lastEditedByUserId", "editingStartedAt", "editingStartedMarkdown", "editingUserIds", "mentionedUserIds", "mentionedByUserIds", "pendingEditCount", "pendingEditBytes" FROM "IncidentPostmortemDocument" WHERE "incidentId" = $1 FOR UPDATE"#;

/// Reads the edits waiting in the document's log (`readEditLog`).
pub const READ_EDIT_LOG: &str =
    r#"SELECT "_id", "yjsUpdate" FROM "IncidentPostmortemDocumentEdit" WHERE "incidentId" = $1"#;

/// Deletes the edits folded into the state (`deleteFoldedEdits`).
pub const DELETE_FOLDED_EDITS: &str =
    r#"DELETE FROM "IncidentPostmortemDocumentEdit" WHERE "_id" = ANY($1::uuid[])"#;

/// Adds an edit to the document's log and marks the document edited, when the document with
/// what waits in its log and the edit stays within the limit (`addEdit`): both or neither.
pub const ADD_EDIT: &str = r#"WITH "kept" AS (
         UPDATE "IncidentPostmortemDocument" SET
           "isWriteBackPending" = true,
           "lastEditedAt" = now(),
           "lastEditedByUserId" = COALESCE($2::uuid, "lastEditedByUserId"),
           "editingStartedMarkdown" = CASE WHEN "editingStartedAt" IS NULL THEN "writtenMarkdown" ELSE "editingStartedMarkdown" END,
           "editingStartedAt" = COALESCE("editingStartedAt", now()),
           "editingUserIds" = CASE
             WHEN $3::jsonb IS NULL THEN "editingUserIds"
             WHEN COALESCE("editingUserIds", '[]'::jsonb) @> $3::jsonb THEN "editingUserIds"
             ELSE COALESCE("editingUserIds", '[]'::jsonb) || $3::jsonb
           END,
           "mentionedByUserIds" = CASE
             WHEN "editingStartedAt" IS NULL THEN $7::jsonb
             WHEN $7::jsonb IS NULL THEN "mentionedByUserIds"
             ELSE $7::jsonb || COALESCE("mentionedByUserIds", '{}'::jsonb)
           END,
           "pendingEditCount" = "pendingEditCount" + 1,
           "pendingEditBytes" = "pendingEditBytes" + $4::integer,
           "updatedAt" = now(),
           "version" = "version" + 1
         WHERE "incidentId" = $1
           AND octet_length("state") / 4 * 3 + "pendingEditBytes" + $4::integer <= $5::integer
         RETURNING "projectId", "incidentId", "pendingEditCount", "pendingEditBytes"
       ), "added" AS (
         INSERT INTO "IncidentPostmortemDocumentEdit" ("projectId", "incidentId", "yjsUpdate", "version")
         SELECT "projectId", "incidentId", $6::bytea, 1 FROM "kept"
       )
       SELECT "pendingEditCount", "pendingEditBytes" FROM "kept""#;

/// Writes the state the log was folded into (`foldEditLog`).
pub const FOLD_EDIT_LOG: &str = r#"UPDATE "IncidentPostmortemDocument" SET "state" = $2, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1"#;

/// Reads a document's base state and edit log in one statement (`readDocumentState`).
pub const READ_DOCUMENT_STATE: &str = r#"SELECT "state", ARRAY(SELECT "yjsUpdate" FROM "IncidentPostmortemDocumentEdit" WHERE "incidentId" = $1) AS "edits" FROM "IncidentPostmortemDocument" WHERE "incidentId" = $1"#;

/// Writes the state after merging an external note (`openDocument` / `mergeNoteWrittenElsewhere`).
pub const UPDATE_MERGED_DOCUMENT: &str = r#"UPDATE "IncidentPostmortemDocument" SET "state" = $2, "writtenMarkdown" = $3, "editingStartedMarkdown" = $4, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1"#;

/// Writes the compacted state and marks edits written back (`writeBack`).
pub const WRITE_BACK_DOCUMENT: &str = r#"UPDATE "IncidentPostmortemDocument" SET "state" = $2, "writtenMarkdown" = $3, "isWriteBackPending" = false, "editingStartedMarkdown" = $4, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1"#;

/// Closes an idle editing session and keeps cumulative `mentionedUserIds` (`closeEditingSession`).
pub const CLOSE_EDITING_SESSION: &str = r#"UPDATE "IncidentPostmortemDocument" SET "editingStartedAt" = NULL, "editingStartedMarkdown" = NULL, "editingUserIds" = NULL, "mentionedUserIds" = $2::jsonb, "mentionedByUserIds" = NULL, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1"#;

/// Finds incidents whose documents need write-back or session closing (`findDocumentsToSettle`).
pub const FIND_DOCUMENTS_TO_SETTLE: &str = r#"SELECT "incidentId" FROM "IncidentPostmortemDocument"
         WHERE "deletedAt" IS NULL
           AND ("isWriteBackPending" = true OR "editingStartedAt" IS NOT NULL)
           AND (("isWriteBackPending" = true AND "lastEditedAt" < $1) OR ("isWriteBackPending" = false AND "editingStartedAt" IS NOT NULL AND "lastEditedAt" < $2))
         ORDER BY "lastEditedAt" ASC
         LIMIT $3"#;

/// Node's statements, as this store runs them: each is in `IncidentPostmortemDocumentService`,
/// its table names and columns written out.
pub const NODE_STATEMENTS: [&str; 11] = [
    INSERT_DOCUMENT,
    LOCK_DOCUMENT,
    READ_EDIT_LOG,
    DELETE_FOLDED_EDITS,
    ADD_EDIT,
    FOLD_EDIT_LOG,
    READ_DOCUMENT_STATE,
    UPDATE_MERGED_DOCUMENT,
    WRITE_BACK_DOCUMENT,
    CLOSE_EDITING_SESSION,
    FIND_DOCUMENTS_TO_SETTLE,
];

/// Reads the incident's project and postmortem note as OneUptime reads them (`readIncident`:
/// by its id, as root, a deleted incident not there).
pub(super) const READ_INCIDENT: &str = r#"SELECT "projectId", "postmortemNote" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Updates `Incident.postmortemNote` during write-back (`WriteSource.PostmortemEditor`).
pub(super) const UPDATE_INCIDENT_POSTMORTEM_NOTE: &str = r#"UPDATE "Incident" SET "postmortemNote" = $2, "updatedAt" = now(), "lastModifiedAt" = now(), "lastModifiedByUserId" = COALESCE($3::uuid, "lastModifiedByUserId"), "version" = "version" + 1 WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Reads, with the incident's note, what the write-back's update compares the postmortem with
/// before it writes (`recordStoredValuesBeforeUpdate`): whether the status page is to show it,
/// and where its subscriber notification stands.
pub(super) const READ_INCIDENT_POSTMORTEM: &str = r#"SELECT "projectId", "postmortemNote", "showPostmortemOnStatusPage", "subscriberNotificationStatusOnPostmortemPublished" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Puts the postmortem's subscriber notification back to Pending for
/// `Incident:SendPostmortemNotificationToSubscribers`, only while it still stands at `$2`
/// (`IncidentService.setPostmortemNotificationPending`: a hook-free compare-and-set, a null
/// matched as null).
pub(super) const QUEUE_POSTMORTEM_NOTIFICATION: &str = r#"UPDATE "Incident" SET "subscriberNotificationStatusOnPostmortemPublished" = 'Pending', "subscriberNotificationStatusMessageOnPostmortemPublished" = $3, "updatedAt" = now() WHERE "_id" = $1 AND "deletedAt" IS NULL AND "subscriberNotificationStatusOnPostmortemPublished" IS NOT DISTINCT FROM $2"#;

/// What the postmortem's notification says while it waits for the job
/// (`IncidentPostmortemPublication.queuedMessage`).
pub const POSTMORTEM_QUEUED_MESSAGE: &str =
    "Postmortem published. Subscribers will be notified shortly.";

/// Whether the status page shows a postmortem whose Publish on Status Page switch is `show`
/// and whose note is `note`: switched on, with a note that says something
/// (`IncidentPostmortemPublication.isPublished`).
pub(super) fn is_postmortem_published(show: bool, note: &str) -> bool {
    show && !note.trim().is_empty()
}

/// Whether a notification is on its way already: waiting for the job, or being sent
/// (`IncidentPostmortemPublication.isOnItsWay`).
pub(super) fn is_notification_on_its_way(status: Option<&str>) -> bool {
    matches!(status, Some("Pending" | "InProgress"))
}

/// Reads an incident's number fields for composing its postmortem feed entry.
pub(super) const READ_INCIDENT_NUMBER: &str = r#"SELECT "incidentNumber", "incidentNumberWithPrefix" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Records an `EditingSession` snapshot in `IncidentPostmortemVersion`.
pub(super) const INSERT_POSTMORTEM_VERSION: &str = r#"INSERT INTO "IncidentPostmortemVersion" ("projectId", "incidentId", "markdown", "kind", "editorUserIds", "createdByUserId", "version") VALUES ($1, $2, $3, $4, $5::jsonb, $6, 1) RETURNING "_id""#;

/// Records one `PostmortemNote` feed entry in `IncidentFeed` when an editing session closes.
pub(super) const INSERT_INCIDENT_FEED: &str = r#"INSERT INTO "IncidentFeed" ("projectId", "incidentId", "feedInfoInMarkdown", "incidentFeedEventType", "displayColor", "userId", "createdByUserId", "postedAt", "version") VALUES ($1, $2, $3, $4, $5, $6, $6, now(), 1) RETURNING "_id""#;

/// What is kept of an editing session that changed the postmortem, written as it is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmortemSessionRecords {
    /// Created `IncidentPostmortemVersion._id`.
    pub version_id: Uuid,
    /// Created `IncidentFeed._id`.
    pub feed_id: Uuid,
    /// What the feed's notifier is told of it.
    pub feed: PostmortemFeedCreated,
}

/// Postmortem documents kept in Node's tables, `IncidentPostmortemDocument` and
/// `IncidentPostmortemDocumentEdit`, by Node's statements.
#[derive(Debug, Clone)]
pub struct PgPostmortemDocumentStore {
    pub(super) pool: PgPool,
    pub(super) limits: PostmortemDocumentLimits,
    pub(super) pg_service: Option<Arc<PgService>>,
    pub(super) mention_notifier: Option<Arc<dyn PostmortemMentionNotifier>>,
    pub(super) feed_notifier: Option<Arc<dyn PostmortemFeedNotifier>>,
    pub(super) dashboard_url: Option<String>,
}

/// A document's row, as it is read to change it (`PostmortemDocumentRow`).
pub(super) struct LockedDocument {
    pub(super) project_id: Uuid,
    pub(super) incident_id: Uuid,
    pub(super) state: String,
    pub(super) written_markdown: Option<String>,
    pub(super) is_write_back_pending: bool,
    pub(super) last_edited_at: Option<DateTime<Utc>>,
    pub(super) last_edited_by_user_id: Option<Uuid>,
    pub(super) editing_started_at: Option<DateTime<Utc>>,
    pub(super) editing_started_markdown: Option<String>,
    pub(super) editing_user_ids: Vec<String>,
    pub(super) mentioned_user_ids: Vec<String>,
    pub(super) mentioned_by_user_ids: HashMap<String, String>,
    pub(super) pending_edit_count: i32,
    pub(super) pending_edit_bytes: i32,
}

pub(super) fn parse_uuid_list(value: Option<Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            Value::String(s) if is_object_id(s.trim()) => Some(s.trim().to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

pub(super) fn parse_uuid_map(value: Option<Value>) -> HashMap<String, String> {
    let Some(Value::Object(entries)) = value else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (k, v) in entries {
        if let Value::String(val) = v {
            if is_object_id(k.trim()) && is_object_id(val.trim()) {
                map.insert(
                    k.trim().to_ascii_lowercase(),
                    val.trim().to_ascii_lowercase(),
                );
            }
        }
    }
    map
}

impl PgPostmortemDocumentStore {
    /// A store over the database `pool` connects to, within Node's limits.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            limits: PostmortemDocumentLimits::default(),
            pg_service: None,
            mention_notifier: None,
            feed_notifier: None,
            dashboard_url: None,
        }
    }

    /// This store, writing the notes back through `service`, as any update of an incident is
    /// written (`IncidentService.updateOneById`, #16836): the postmortem's status moves on, the
    /// images in its note can be seen on the status page, its subscribers are told, the workflows
    /// that watch the incident start, and the change is in the audit log. Without it the note is
    /// written straight into the incident's row.
    #[must_use]
    pub fn with_pg_service(mut self, service: Arc<PgService>) -> Self {
        self.pg_service = Some(service);
        self
    }

    /// This store, keeping documents within `limits`.
    #[must_use]
    pub fn with_limits(mut self, limits: PostmortemDocumentLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Configures a mention notification hook invoked when an editing session closes.
    #[must_use]
    pub fn with_mention_notifier(mut self, notifier: Arc<dyn PostmortemMentionNotifier>) -> Self {
        self.mention_notifier = Some(notifier);
        self
    }

    /// Configures a post-create hook invoked after settling records a postmortem `IncidentFeed` row.
    #[must_use]
    pub fn with_feed_notifier(mut self, notifier: Arc<dyn PostmortemFeedNotifier>) -> Self {
        self.feed_notifier = Some(notifier);
        self
    }

    /// Configures the dashboard base URL used in postmortem feed items.
    #[must_use]
    pub fn with_dashboard_url(mut self, dashboard_url: impl Into<String>) -> Self {
        self.dashboard_url = Some(dashboard_url.into());
        self
    }

    /// The document's row, locked (`lockRow`): with none, the postmortem is not open for
    /// editing.
    pub(super) async fn lock_document(
        connection: &mut PgConnection,
        incident_id: Uuid,
    ) -> Result<LockedDocument, PostmortemDocumentRefusal> {
        let row = sqlx::query(LOCK_DOCUMENT)
            .bind(incident_id)
            .fetch_optional(&mut *connection)
            .await
            .map_err(failed)?
            .ok_or(PostmortemDocumentRefusal::NotJoined)?;
        Ok(LockedDocument {
            project_id: row.try_get("projectId").map_err(failed)?,
            incident_id: row.try_get("incidentId").map_err(failed)?,
            state: row.try_get("state").map_err(failed)?,
            written_markdown: row.try_get("writtenMarkdown").map_err(failed)?,
            is_write_back_pending: row.try_get("isWriteBackPending").map_err(failed)?,
            last_edited_at: row.try_get("lastEditedAt").map_err(failed)?,
            last_edited_by_user_id: row.try_get("lastEditedByUserId").map_err(failed)?,
            editing_started_at: row.try_get("editingStartedAt").map_err(failed)?,
            editing_started_markdown: row.try_get("editingStartedMarkdown").map_err(failed)?,
            editing_user_ids: parse_uuid_list(row.try_get("editingUserIds").map_err(failed)?),
            mentioned_user_ids: parse_uuid_list(row.try_get("mentionedUserIds").map_err(failed)?),
            mentioned_by_user_ids: parse_uuid_map(
                row.try_get("mentionedByUserIds").map_err(failed)?,
            ),
            pending_edit_count: row.try_get("pendingEditCount").map_err(failed)?,
            pending_edit_bytes: row.try_get("pendingEditBytes").map_err(failed)?,
        })
    }

    /// The edits waiting in the document's log, read with its row locked (`readEditLog`): no
    /// edit is added meanwhile, so these are all of them.
    pub(super) async fn read_edit_log(
        connection: &mut PgConnection,
        incident_id: Uuid,
    ) -> Result<Vec<(Uuid, Vec<u8>)>, PostmortemDocumentRefusal> {
        sqlx::query_as(READ_EDIT_LOG)
            .bind(incident_id)
            .fetch_all(&mut *connection)
            .await
            .map_err(failed)
    }

    /// Deletes folded edit rows when `ids` is non-empty (`deleteFoldedEdits`).
    pub(super) async fn delete_folded_edits(
        connection: &mut PgConnection,
        ids: &[Uuid],
    ) -> Result<(), PostmortemDocumentRefusal> {
        if ids.is_empty() {
            return Ok(());
        }
        sqlx::query(DELETE_FOLDED_EDITS)
            .bind(ids)
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// Writes `markdown` to the incident's postmortem note through `service`, hooks and all, as
    /// the postmortem editor: the person who edited last named, and marked as the editor's own
    /// write, so it is not merged into the document it came from, and is in the incident's feed
    /// once, as the editing session closes.
    async fn write_note_through_hooks(
        service: &PgService,
        document: &LockedDocument,
        markdown: &str,
    ) -> Result<(), PostmortemDocumentRefusal> {
        let incidents =
            find_table("Incident").ok_or_else(|| failed("no table is named Incident"))?;
        let data = PgRow::from_iter([("postmortemNote".to_string(), Value::from(markdown))]);
        let mut props = InteractionProps::root();
        props.tenant_id = Some(document.project_id.to_string());
        props.user_id = document.last_edited_by_user_id.map(|id| id.to_string());
        props.write_source = Some(WriteSource::PostmortemEditor);
        service
            .update_one_by_id(incidents, document.incident_id, data, None, &props)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// Writes `markdown` straight into the incident's row, for a store without a service, and
    /// queues its subscribers' notification when that publishes the postmortem. `before` is what
    /// the row held: whether the status page is to show the postmortem, its note, and where its
    /// notification stood.
    async fn write_note_directly(
        connection: &mut PgConnection,
        document: &LockedDocument,
        markdown: &str,
        before: (bool, &str, Option<String>),
    ) -> Result<(), PostmortemDocumentRefusal> {
        sqlx::query(UPDATE_INCIDENT_POSTMORTEM_NOTE)
            .bind(document.incident_id)
            .bind(markdown)
            .bind(document.last_edited_by_user_id)
            .execute(&mut *connection)
            .await
            .map_err(failed)?;

        // A note written into a postmortem that is switched on but had nothing to show
        // publishes it: its subscribers are told, as when the API writes it
        // (`IncidentService.applyPostmortemUpdate`). A notification on its way already is
        // left to go, unless the run holding it skipped it meanwhile, as not shown yet.
        let (show_on_status_page, note_before, notification_status) = before;
        if is_postmortem_published(show_on_status_page, note_before)
            || !is_postmortem_published(show_on_status_page, markdown)
        {
            return Ok(());
        }
        let expected_status = if is_notification_on_its_way(notification_status.as_deref()) {
            Some("Skipped")
        } else {
            notification_status.as_deref()
        };
        sqlx::query(QUEUE_POSTMORTEM_NOTIFICATION)
            .bind(document.incident_id)
            .bind(expected_status)
            .bind(POSTMORTEM_QUEUED_MESSAGE)
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// Reads the document's full merged Yjs v1 state (base state + edit log) in one query
    /// (`readDocumentState`), or `None` if nobody has opened it yet.
    pub async fn read_document_state(
        &self,
        incident_id: Uuid,
    ) -> Result<Option<Vec<u8>>, PostmortemDocumentRefusal> {
        let row: Option<(String, Vec<Vec<u8>>)> = sqlx::query_as(READ_DOCUMENT_STATE)
            .bind(incident_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some((state_b64, edits)) = row else {
            return Ok(None);
        };
        let state = STANDARD.decode(state_b64).map_err(failed)?;
        Ok(Some(merge_edit_log(&state, &edits)?))
    }

    /// Whether the document currently stored in PostgreSQL (state + log) already holds every
    /// insertion and deletion of `update` (`isHeldByDocument`).
    pub(super) async fn is_held_by_document(
        &self,
        incident_id: Uuid,
        update: &[u8],
    ) -> Result<bool, PostmortemDocumentRefusal> {
        let Some(state) = self.read_document_state(incident_id).await? else {
            return Ok(false);
        };
        let known = read_known_document_state(&state)?;
        is_known_to_document(update, &known)
    }

    /// Adds the edit to the document's log and marks the document edited, recording its editor
    /// and who they newly mentioned (`addEdit`, #14116).
    pub(super) async fn add_edit(
        &self,
        connection: &mut PgConnection,
        incident_id: Uuid,
        update: &[u8],
        editor: Option<Uuid>,
        mentioned_by_json: Option<&str>,
    ) -> Result<Option<(i32, i32)>, PostmortemDocumentRefusal> {
        let editors =
            editor.map(|editor| json!([editor.to_string().to_ascii_lowercase()]).to_string());
        sqlx::query_as(ADD_EDIT)
            .bind(incident_id)
            .bind(editor)
            .bind(editors)
            .bind(i32::try_from(update.len()).map_err(failed)?)
            .bind(i32::try_from(self.limits.max_document_bytes).map_err(failed)?)
            .bind(update)
            .bind(mentioned_by_json)
            .fetch_optional(&mut *connection)
            .await
            .map_err(failed)
    }

    /// Folds the document's log into its state, with its row locked (`foldEditLog`): the state
    /// written compacted, the counts back to none, the edits deleted. Whether there was
    /// anything to fold.
    pub(super) async fn fold_edit_log(
        connection: &mut PgConnection,
        incident_id: Uuid,
        document: &LockedDocument,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        let edits = Self::read_edit_log(connection, incident_id).await?;
        let counted = (document.pending_edit_count, document.pending_edit_bytes);
        if edits.is_empty() && counted == (0, 0) {
            return Ok(false);
        }
        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let (ids, updates): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
        let state = compacted(&merge_edit_log(&state, &updates)?)?;
        sqlx::query(FOLD_EDIT_LOG)
            .bind(incident_id)
            .bind(STANDARD.encode(state))
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
        Self::delete_folded_edits(connection, &ids).await?;
        Ok(true)
    }

    /// Folds the document's log into its state now (`compact`): for a log that grew long.
    pub async fn compact(&self, incident_id: Uuid) -> Result<bool, PostmortemDocumentRefusal> {
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = match Self::lock_document(&mut tx, incident_id).await {
            Ok(doc) => doc,
            Err(PostmortemDocumentRefusal::NotJoined) => {
                tx.commit().await.map_err(failed)?;
                return Ok(false);
            }
            Err(err) => return Err(err),
        };
        let folded = Self::fold_edit_log(&mut tx, incident_id, &document).await?;
        tx.commit().await.map_err(failed)?;
        Ok(folded)
    }

    /// Closes an idle, written-back editing session (`closeEditingSession`), together with what
    /// is written of it: its version and its line in the incident's feed, when it changed the
    /// postmortem, and whom it mentioned first, until they are told. When any of it cannot be
    /// written, the session stays open, and the next run closes it with all of it (#17819).
    pub async fn close_editing_session(
        &self,
        incident_id: Uuid,
        idle_before: DateTime<Utc>,
    ) -> Result<
        Option<(
            ClosedPostmortemEditingSession,
            Option<PostmortemSessionRecords>,
        )>,
        PostmortemDocumentRefusal,
    > {
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = match Self::lock_document(&mut tx, incident_id).await {
            Ok(doc) => doc,
            Err(PostmortemDocumentRefusal::NotJoined) => {
                tx.commit().await.map_err(failed)?;
                return Ok(None);
            }
            Err(err) => return Err(err),
        };

        if document.editing_started_at.is_none()
            || document.is_write_back_pending
            || document.pending_edit_count > 0
            || document.pending_edit_bytes > 0
            || document.last_edited_at.is_some_and(|at| at > idle_before)
        {
            tx.commit().await.map_err(failed)?;
            return Ok(None);
        }

        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let mentioned_now = get_mentioned_ids_from_state(&state)?;
        let mentioned_before = document.mentioned_user_ids.clone();
        let mut mentioned = mentioned_before.clone();
        for id in &mentioned_now {
            if !mentioned.contains(id) {
                mentioned.push(id.clone());
            }
        }

        sqlx::query(CLOSE_EDITING_SESSION)
            .bind(incident_id)
            .bind(serde_json::to_string(&mentioned).map_err(failed)?)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let session = ClosedPostmortemEditingSession {
            project_id: document.project_id.to_string().to_ascii_lowercase(),
            incident_id: document.incident_id.to_string().to_ascii_lowercase(),
            markdown: document.written_markdown.unwrap_or_default(),
            markdown_before: document.editing_started_markdown.unwrap_or_default(),
            editor_user_ids: document.editing_user_ids,
            last_edited_by_user_id: document
                .last_edited_by_user_id
                .map(|id| id.to_string().to_ascii_lowercase()),
            started_at: document.editing_started_at,
            ended_at: document.last_edited_at,
            state,
            mentioned_user_ids_before: mentioned_before,
            mentioned_user_ids: mentioned_now,
            mentioned_by_user_ids: document.mentioned_by_user_ids,
        };
        mentions_to_tell::keep(&mut tx, &build_mention_dispatches(&session)).await?;
        let records = if session.markdown == session.markdown_before {
            None
        } else {
            Some(self.write_session_records(&mut tx, &session).await?)
        };
        tx.commit().await.map_err(failed)?;
        Ok(Some((session, records)))
    }

    /// Writes the version of `session`, and its line in the incident's feed.
    async fn write_session_records(
        &self,
        connection: &mut PgConnection,
        session: &ClosedPostmortemEditingSession,
    ) -> Result<PostmortemSessionRecords, PostmortemDocumentRefusal> {
        let project_id = Uuid::try_parse(&session.project_id).map_err(failed)?;
        let incident_id = Uuid::try_parse(&session.incident_id).map_err(failed)?;
        let last_editor = session
            .last_edited_by_user_id
            .as_deref()
            .and_then(|id| Uuid::try_parse(id).ok());
        let incident_label = Self::read_incident_label(&mut *connection, incident_id).await?;
        let feed_markdown = postmortem_feed_markdown(
            self.dashboard_url.as_deref(),
            &session.project_id,
            &session.incident_id,
            &incident_label,
            &session.markdown,
        );
        let version_id: Uuid = sqlx::query_scalar(INSERT_POSTMORTEM_VERSION)
            .bind(project_id)
            .bind(incident_id)
            .bind(&session.markdown)
            .bind(POSTMORTEM_VERSION_KIND_EDITING_SESSION)
            .bind(serde_json::to_string(&session.editor_user_ids).map_err(failed)?)
            .bind(last_editor)
            .fetch_one(&mut *connection)
            .await
            .map_err(failed)?;
        let feed_id: Uuid = sqlx::query_scalar(INSERT_INCIDENT_FEED)
            .bind(project_id)
            .bind(incident_id)
            .bind(&feed_markdown)
            .bind(POSTMORTEM_FEED_EVENT_TYPE)
            .bind(POSTMORTEM_FEED_COLOR)
            .bind(last_editor)
            .fetch_one(&mut *connection)
            .await
            .map_err(failed)?;
        Ok(PostmortemSessionRecords {
            version_id,
            feed_id,
            feed: PostmortemFeedCreated {
                feed_id: feed_id.to_string(),
                project_id: session.project_id.clone(),
                incident_id: session.incident_id.clone(),
                feed_markdown,
                user_id: session.last_edited_by_user_id.clone(),
            },
        })
    }

    /// Tells the people nobody told yet that a closed session mentioned them, in the postmortem
    /// of `incident` or else in every one: the groups that were told. What cannot be read now
    /// waits for the next run.
    async fn tell_mentions(&self, incident: Option<Uuid>) -> Vec<PostmortemMentionDispatch> {
        let mut told = Vec::new();
        let Some(notifier) = &self.mention_notifier else {
            return told;
        };
        let waiting = mentions_to_tell::read(&self.pool, incident).await;
        for (line, dispatch) in waiting.unwrap_or_default() {
            let Ok(telling) = notifier.prepare(&dispatch).await else {
                continue;
            };
            // Another server that took the line first tells them.
            if mentions_to_tell::take(&self.pool, line).await == Ok(true) {
                telling.await;
                told.push(dispatch);
            }
        }
        told
    }

    /// Finds incidents whose documents need write-back or session closing (`findDocumentsToSettle`).
    pub async fn find_documents_to_settle(
        &self,
        write_back_before: DateTime<Utc>,
        idle_before: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<Uuid>, PostmortemDocumentRefusal> {
        sqlx::query_scalar(FIND_DOCUMENTS_TO_SETTLE)
            .bind(write_back_before)
            .bind(idle_before)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)
    }

    /// Reads an incident's formatted display label (`Incident #N` or `Incident PREFIX-N`).
    async fn read_incident_label(
        connection: &mut PgConnection,
        incident_id: Uuid,
    ) -> Result<String, PostmortemDocumentRefusal> {
        let row: Option<(Option<i32>, Option<String>)> = sqlx::query_as(READ_INCIDENT_NUMBER)
            .bind(incident_id)
            .fetch_optional(connection)
            .await
            .map_err(failed)?;
        Ok(match row {
            Some((_, Some(prefix))) if !prefix.trim().is_empty() => format!("Incident {prefix}"),
            Some((Some(num), _)) => format!("Incident #{num}"),
            _ => "Incident".to_string(),
        })
    }
}

#[async_trait]
impl PostmortemDocumentStore for PgPostmortemDocumentStore {
    async fn open_document(
        &self,
        tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        let opened = self
            .open_document_for_page(tenant_id, incident_id, client_state_vector)
            .await?;
        Ok((opened.update, opened.state_vector))
    }

    async fn open_document_for_page(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<PostmortemDocumentOpening, PostmortemDocumentRefusal> {
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let incident: Option<(Uuid, Option<String>)> = sqlx::query_as(READ_INCIDENT)
            .bind(incident_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        // Gone: no postmortem to open.
        let (project_id, note) = incident.ok_or(PostmortemDocumentRefusal::NotAuthorized)?;
        let note = note.unwrap_or_default();

        // Seed Yjs document from Markdown (empty or non-empty, #14115).
        let seed = STANDARD.encode(encode_ydoc_state(&create_ydoc_from_markdown(&note)));

        let mut tx = self.pool.begin().await.map_err(failed)?;
        // The row exists before it is locked: two first opens lock the same one.
        sqlx::query(INSERT_DOCUMENT)
            .bind(project_id)
            .bind(incident_id)
            .bind(&seed)
            .bind(&note)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        let document = Self::lock_document(&mut tx, incident_id)
            .await
            .map_err(|_| PostmortemDocumentRefusal::Failed)?;
        let edits = Self::read_edit_log(&mut tx, incident_id).await?;

        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let (edit_ids, edit_updates): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
        let current = merge_edit_log(&state, &edit_updates)?;

        let merged = merge_note_into_state(&current, document.written_markdown.as_deref(), &note)?;

        // If an external note was merged in, persist the updated state and fold the log.
        if let Some(ref m) = merged {
            let rebased_start = document.editing_started_at.and_then(|_| {
                rebase_editing_started_markdown(
                    Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                    document.written_markdown.as_deref(),
                    &note,
                )
            });
            sqlx::query(UPDATE_MERGED_DOCUMENT)
                .bind(incident_id)
                .bind(STANDARD.encode(&m.state))
                .bind(&note)
                .bind(rebased_start)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
            Self::delete_folded_edits(&mut tx, &edit_ids).await?;
        }

        tx.commit().await.map_err(failed)?;

        let (final_state, merged_update) = match merged {
            Some(m) => (m.state, m.update.map(|u| STANDARD.encode(u))),
            None => (current, None),
        };
        let known = read_known_document_state(&final_state)?;
        let (update, state_vector) = opening(&final_state, client_state_vector)?;

        Ok(PostmortemDocumentOpening {
            update,
            state_vector,
            merged_update,
            known: Some(known),
        })
    }

    async fn apply_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        self.apply_update_with_known(tenant_id, incident_id, update, editor_user_id, None)
            .await
    }

    async fn apply_update_with_known(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
        known: Option<&PostmortemDocumentKnownState>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        let edit = self.limits.check_edit(update, known)?;
        if !edit.is_new {
            return Ok(false);
        }
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        if known.is_some() && self.is_held_by_document(incident_id, update).await? {
            return Ok(false);
        }

        let editor = editor_user_id.and_then(|id| Uuid::try_parse(id).ok());
        let mentioned_ids = get_mentioned_ids_inserted_by(update);
        let mentioned_by = to_mentioned_by_user_ids_json(&mentioned_ids, editor);

        let mentioned_by = mentioned_by.as_deref();
        let added = if edit.brings_elements {
            // With its row locked, so that no two edits, each fine without the other, are added.
            let mut tx = self.pool.begin().await.map_err(failed)?;
            let document = Self::lock_document(&mut tx, incident_id).await?;
            let state = STANDARD.decode(&document.state).map_err(failed)?;
            let edits = Self::read_edit_log(&mut tx, incident_id).await?;
            let (_, edits): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
            check_nesting_with(&state, &edits, update)?;
            let added = self
                .add_edit(&mut tx, incident_id, update, editor, mentioned_by)
                .await?;
            tx.commit().await.map_err(failed)?;
            added
        } else {
            let mut connection = self.pool.acquire().await.map_err(failed)?;
            self.add_edit(&mut connection, incident_id, update, editor, mentioned_by)
                .await?
        };

        let (count, bytes) = match added {
            Some(pending) => pending,
            // Not added: the document is gone, or too large with the edit. Fold and retry once.
            None => {
                let mut tx = self.pool.begin().await.map_err(failed)?;
                let document = Self::lock_document(&mut tx, incident_id).await?;
                let added = match Self::fold_edit_log(&mut tx, incident_id, &document).await? {
                    true => {
                        self.add_edit(&mut tx, incident_id, update, editor, mentioned_by)
                            .await?
                    }
                    false => None,
                };
                tx.commit().await.map_err(failed)?;
                added.ok_or(PostmortemDocumentRefusal::TooLarge)?
            }
        };

        // Folded meanwhile, without holding up the edit that found the log long.
        if self.limits.is_fold_due(count.into(), bytes.into()) {
            let store = self.clone();
            ou_runtime::requests::spawn(async move {
                let _ = store.compact(incident_id).await;
            });
        }
        Ok(true)
    }

    fn announces_note_writes(&self) -> bool {
        self.pg_service.is_some()
    }

    async fn write_back(
        &self,
        incident_id: &str,
    ) -> Result<PostmortemWriteBack, PostmortemDocumentRefusal> {
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = match Self::lock_document(&mut tx, incident_id).await {
            Ok(doc) => doc,
            Err(PostmortemDocumentRefusal::NotJoined) => {
                tx.commit().await.map_err(failed)?;
                return Ok(PostmortemWriteBack::default());
            }
            Err(err) => return Err(err),
        };

        let project_id_str = document.project_id.to_string().to_ascii_lowercase();
        if !document.is_write_back_pending
            && document.pending_edit_count == 0
            && document.pending_edit_bytes == 0
        {
            tx.commit().await.map_err(failed)?;
            return Ok(PostmortemWriteBack {
                project_id: Some(project_id_str),
                is_note_written: false,
                merged_update: None,
                markdown: document.written_markdown,
            });
        }

        let incident: Option<(Uuid, Option<String>, bool, Option<String>)> =
            sqlx::query_as(READ_INCIDENT_POSTMORTEM)
                .bind(incident_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?;
        let Some((_inc_project_id, incident_note_opt, show_on_status_page, notification_status)) =
            incident
        else {
            tx.commit().await.map_err(failed)?;
            return Ok(PostmortemWriteBack {
                project_id: Some(project_id_str),
                is_note_written: false,
                merged_update: None,
                markdown: None,
            });
        };
        let incident_note = incident_note_opt.unwrap_or_default();

        let edits = Self::read_edit_log(&mut tx, incident_id).await?;
        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let (edit_ids, edit_updates): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
        let current = merge_edit_log(&state, &edit_updates)?;

        let merged = merge_note_into_state(
            &current,
            document.written_markdown.as_deref(),
            &incident_note,
        )?;
        let state_for_doc = merged
            .as_ref()
            .map_or(current.as_slice(), |m| m.state.as_slice());
        let ydoc = create_ydoc_from_state(state_for_doc)?;
        let markdown = ydoc_to_markdown(&ydoc);
        let is_note_written = markdown != incident_note;

        if is_note_written {
            match &self.pg_service {
                Some(service) => {
                    Self::write_note_through_hooks(service, &document, &markdown).await?;
                }
                None => {
                    let before = (
                        show_on_status_page,
                        incident_note.as_str(),
                        notification_status,
                    );
                    Self::write_note_directly(&mut tx, &document, &markdown, before).await?;
                }
            }
        }

        let next_started_markdown = if merged.is_some() && document.editing_started_at.is_some() {
            rebase_editing_started_markdown(
                Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                document.written_markdown.as_deref(),
                &incident_note,
            )
        } else {
            document.editing_started_markdown
        };

        let compacted_state = STANDARD.encode(encode_ydoc_state(&ydoc));
        sqlx::query(WRITE_BACK_DOCUMENT)
            .bind(incident_id)
            .bind(compacted_state)
            .bind(&markdown)
            .bind(next_started_markdown)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        Self::delete_folded_edits(&mut tx, &edit_ids).await?;
        tx.commit().await.map_err(failed)?;

        Ok(PostmortemWriteBack {
            project_id: Some(project_id_str),
            is_note_written,
            merged_update: merged.and_then(|m| m.update).map(|u| STANDARD.encode(u)),
            markdown: Some(markdown),
        })
    }

    async fn settle(
        &self,
        incident_id: &str,
        idle_before: DateTime<Utc>,
    ) -> Result<PostmortemSettleResult, PostmortemDocumentRefusal> {
        let write_back = self.write_back(incident_id).await?;
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let Some((session, records)) = self.close_editing_session(incident_id, idle_before).await?
        else {
            return Ok(PostmortemSettleResult {
                write_back,
                ..PostmortemSettleResult::default()
            });
        };
        if let Some(records) = &records {
            if let Some(service) = &self.pg_service {
                service
                    .announce_insert("IncidentFeed", &[records.feed_id])
                    .await;
            }
            if let Some(notifier) = &self.feed_notifier {
                // One that fails takes nothing back of what is written.
                let _ = notifier.on_feed_created(&records.feed).await;
            }
        }
        Ok(PostmortemSettleResult {
            write_back,
            closed_session: Some(session),
            version_id: records
                .as_ref()
                .map(|records| records.version_id.to_string()),
            feed_id: records.map(|records| records.feed.feed_id),
            mention_groups: self.tell_mentions(Some(incident_id)).await,
        })
    }

    async fn settle_due_documents(
        &self,
        write_back_before: DateTime<Utc>,
        idle_before: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<(String, PostmortemSettleResult)>, PostmortemDocumentRefusal> {
        // Those a server left untold that stopped after it closed their session.
        self.tell_mentions(None).await;
        let due_ids = self
            .find_documents_to_settle(write_back_before, idle_before, limit)
            .await?;
        let mut settled = Vec::new();
        for incident_id in due_ids {
            let id_str = incident_id.to_string();
            // One document that fails to settle holds up none of the others.
            if let Ok(result) = self.settle(&id_str, idle_before).await {
                settled.push((id_str, result));
            }
        }
        Ok(settled)
    }

    async fn merge_note_written_elsewhere(
        &self,
        incident_id: &str,
        note: &str,
    ) -> Result<Option<String>, PostmortemDocumentRefusal> {
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = match Self::lock_document(&mut tx, incident_id).await {
            Ok(doc) => doc,
            Err(PostmortemDocumentRefusal::NotJoined) => {
                tx.commit().await.map_err(failed)?;
                return Ok(None);
            }
            Err(err) => return Err(err),
        };

        if document.written_markdown.as_deref().unwrap_or_default() == note {
            tx.commit().await.map_err(failed)?;
            return Ok(None);
        }

        let edits = Self::read_edit_log(&mut tx, incident_id).await?;
        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let (edit_ids, edit_updates): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
        let current = merge_edit_log(&state, &edit_updates)?;

        let Some(merged) =
            merge_note_into_state(&current, document.written_markdown.as_deref(), note)?
        else {
            tx.commit().await.map_err(failed)?;
            return Ok(None);
        };

        let rebased_start = document.editing_started_at.and_then(|_| {
            rebase_editing_started_markdown(
                Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                document.written_markdown.as_deref(),
                note,
            )
        });

        sqlx::query(UPDATE_MERGED_DOCUMENT)
            .bind(incident_id)
            .bind(STANDARD.encode(&merged.state))
            .bind(note)
            .bind(rebased_start)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        Self::delete_folded_edits(&mut tx, &edit_ids).await?;
        tx.commit().await.map_err(failed)?;

        Ok(merged.update.map(|u| STANDARD.encode(u)))
    }
}

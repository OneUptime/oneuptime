//! The postmortem document engine, the public note approval engine's guards and
//! the feed helpers (src/postmortem.rs). The document engine stands in for
//! IncidentPostmortemDocumentService without Yjs; where it follows that service,
//! these tests pin what the service does.

use crate::common::{at, in_memory, incident, user_in, AnyError, TestResult, PROJ, USER_A, USER_B};
use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::postmortem::{
    create_state_change_feed_items, MAX_POSTMORTEM_DOCUMENT_BYTES,
    MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES, POSTMORTEM_DOCUMENT_TOO_LARGE, POSTMORTEM_EDIT_TOO_LARGE,
    POSTMORTEM_NOT_JOINED, POSTMORTEM_SEEN_UPDATES_KEPT,
};
use ou_domain_incidents::state::{DomainError, NoteKind, WriteSource};
use ou_domain_incidents::testing::TwinBundle;

const INC: &str = "1ac1de00-0000-4000-8000-000000000001";
const OTHER_INC: &str = "1ac1de00-0000-4000-8000-000000000002";

fn t0() -> Result<DateTime<Utc>, AnyError> {
    at(2026, 3, 2, 9, 0)
}

/// The in-memory domain at `t0`, holding incident `INC` whose postmortem note is `note`,
/// and `OTHER_INC` with no note.
async fn with_note(note: &str) -> Result<TwinBundle, AnyError> {
    let bundle = in_memory();
    bundle.5.set(t0()?);
    let mut record = incident(INC, t0()?);
    record.postmortem_note = note.to_string();
    bundle.1.upsert_incident(record).await?;
    bundle.1.upsert_incident(incident(OTHER_INC, t0()?)).await?;
    Ok(bundle)
}

/// Writes `note` to the incident as the API would: somewhere other than the editor.
async fn write_note_elsewhere(bundle: &TwinBundle, note: &str) -> TestResult {
    let mut record = bundle.1.get_incident(INC).await?.ok_or("incident")?;
    record.postmortem_note = note.to_string();
    bundle.1.upsert_incident(record).await?;
    Ok(())
}

async fn note_of(bundle: &TwinBundle) -> Result<String, AnyError> {
    Ok(bundle
        .1
        .get_incident(INC)
        .await?
        .ok_or("incident")?
        .postmortem_note)
}

/// Keeps an edit by `user` that leaves the document saying `markdown`.
async fn edit(
    bundle: &TwinBundle,
    update: &str,
    markdown: &str,
    user: &str,
) -> Result<bool, AnyError> {
    let kept = bundle
        .0
        .postmortem_engine
        .apply_edit(
            INC,
            update.as_bytes().to_vec(),
            Some(markdown.to_string()),
            Some(user.to_string()),
            Vec::new(),
        )
        .await?;
    Ok(kept.is_changed)
}

// ---------------------------------------------------------------------------
// Opening a document
// ---------------------------------------------------------------------------

async fn a_postmortem_opens_from_the_incident_note_the_first_time() -> TestResult {
    let bundle = with_note("# Root cause").await?;
    let engine = &bundle.0.postmortem_engine;
    assert!(engine.open_document("no-such-incident").await?.is_none());
    assert!(engine.get_document(INC).is_none());

    let opened = engine.open_document(INC).await?.ok_or("opened")?;
    assert_eq!(opened.project_id, PROJ);
    assert_eq!(opened.markdown, "# Root cause");
    assert_eq!(opened.state, b"# Root cause".to_vec());
    assert!(!opened.merged_external_note);
    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!(doc.written_markdown.as_deref(), Some("# Root cause"));
    assert!(!doc.is_write_back_pending);
    assert_eq!(doc.version, 1);
    assert_eq!(
        format!("{engine:?}"),
        "PostmortemDocumentEngine { open_docs: 1, row_locks: 0 }"
    );
    Ok(())
}

async fn an_opened_postmortem_holds_the_edits_waiting_in_its_log() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    assert!(edit(&bundle, "+b", "# A\nb", USER_A).await?);

    let opened = engine.open_document(INC).await?.ok_or("opened")?;
    assert!(!opened.merged_external_note);
    assert_eq!(opened.state, b"# A+b".to_vec());
    assert_eq!(opened.markdown, "# A\nb");
    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!((doc.pending_edit_count, doc.pending_edit_bytes), (1, 2));
    Ok(())
}

async fn a_note_written_elsewhere_replaces_a_document_with_nothing_waiting() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    write_note_elsewhere(&bundle, "# B").await?;

    let opened = engine.open_document(INC).await?.ok_or("opened")?;
    assert!(opened.merged_external_note);
    assert_eq!(opened.markdown, "# B");
    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!(doc.written_markdown.as_deref(), Some("# B"));
    assert_eq!(doc.editing_started_markdown, None);
    assert_eq!(doc.version, 2);
    Ok(())
}

async fn a_note_written_elsewhere_goes_in_front_of_edits_not_written_back() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    edit(&bundle, "+local", "# A\nlocal", USER_A).await?;
    write_note_elsewhere(&bundle, "# B\n").await?;

    let opened = engine.open_document(INC).await?.ok_or("opened")?;
    assert!(opened.merged_external_note);
    assert_eq!(opened.markdown, "# B\n\n# A\nlocal");
    assert_eq!(opened.state, b"# B\n\n# A\nlocal".to_vec());
    let doc = engine.get_document(INC).ok_or("document")?;
    // The log is folded, the edits still wait to be written back, and the session's
    // starting point moves to the note, so the session is not credited with it.
    assert!(doc.edit_log.is_empty());
    assert_eq!((doc.pending_edit_count, doc.pending_edit_bytes), (0, 0));
    assert!(doc.is_write_back_pending);
    assert_eq!(doc.written_markdown.as_deref(), Some("# B\n"));
    assert_eq!(doc.editing_started_markdown.as_deref(), Some("# B\n"));
    Ok(())
}

// ---------------------------------------------------------------------------
// Edits
// ---------------------------------------------------------------------------

async fn an_empty_edit_or_one_kept_already_changes_nothing() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    let empty = engine
        .apply_edit(
            INC,
            Vec::new(),
            Some("# gone".to_string()),
            None,
            Vec::new(),
        )
        .await?;
    assert!(!empty.is_changed && !empty.is_fold_due);
    assert!(
        !engine
            .get_document(INC)
            .ok_or("document")?
            .is_write_back_pending
    );

    assert!(edit(&bundle, "+b", "# A\nb", USER_A).await?);
    assert!(!edit(&bundle, "+b", "# A\nb", USER_B).await?);
    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!(doc.pending_edit_count, 1);
    assert_eq!(doc.editing_user_ids, vec![USER_A.to_string()]);
    Ok(())
}

async fn an_edit_without_markdown_or_editor_is_kept_and_names_nobody() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    let kept = engine
        .apply_edit(INC, b"+x".to_vec(), None, None, vec![USER_B.to_string()])
        .await?;
    assert!(kept.is_changed && !kept.is_fold_due);
    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!(doc.current_markdown, "# A");
    assert!(doc.is_write_back_pending);
    assert_eq!(doc.editing_started_at, Some(t0()?));
    assert_eq!(doc.editing_started_markdown.as_deref(), Some("# A"));
    assert!(doc.editing_user_ids.is_empty());
    assert!(doc.mentioned_user_ids.is_empty());
    assert_eq!(doc.last_edited_by_user_id, None);
    Ok(())
}

async fn the_first_edit_to_mention_someone_names_who_mentioned_them() -> TestResult {
    let bundle = with_note("").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    let upper = |id: &str| id.to_uppercase();
    engine
        .apply_edit(
            INC,
            b"1".to_vec(),
            Some("@b".to_string()),
            Some(upper(USER_A)),
            vec![upper(USER_B)],
        )
        .await?;
    engine
        .apply_edit(
            INC,
            b"2".to_vec(),
            Some("@b @a".to_string()),
            Some(USER_B.to_string()),
            vec![USER_B.to_string(), USER_A.to_string()],
        )
        .await?;
    engine
        .apply_edit(
            INC,
            b"3".to_vec(),
            Some("@b @a!".to_string()),
            Some(USER_A.to_string()),
            Vec::new(),
        )
        .await?;
    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!(doc.editing_user_ids, vec![USER_A, USER_B]);
    assert_eq!(doc.mentioned_user_ids, vec![USER_B, USER_A]);
    assert_eq!(
        doc.mentioned_by_user_ids.get(USER_B).map(String::as_str),
        Some(USER_A)
    );
    assert_eq!(
        doc.mentioned_by_user_ids.get(USER_A).map(String::as_str),
        Some(USER_B)
    );
    assert_eq!(doc.last_edited_by_user_id.as_deref(), Some(USER_A));
    Ok(())
}

async fn an_edit_to_a_postmortem_nobody_opened_is_refused() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    for incident_id in [INC, "no-such-incident"] {
        let refused = engine
            .apply_edit(
                incident_id,
                b"+b".to_vec(),
                Some("# A\nb".to_string()),
                Some(USER_A.to_string()),
                Vec::new(),
            )
            .await
            .err()
            .ok_or("an edit to a document nobody opened")?;
        assert_eq!(
            refused,
            DomainError::BadData(POSTMORTEM_NOT_JOINED.to_string())
        );
        assert!(engine.get_document(incident_id).is_none());
    }
    assert_eq!(
        POSTMORTEM_NOT_JOINED,
        "This postmortem is not open for editing. Reload it, then try again."
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Writing back and closing the editing session
// ---------------------------------------------------------------------------

async fn edits_are_written_back_once_as_the_postmortem_editor() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    edit(&bundle, "+b", "# A\nb", USER_A).await?;

    let written = engine.write_back(INC).await?;
    assert!(written.is_note_written);
    assert_eq!(written.write_source, WriteSource::PostmortemEditor);
    assert_eq!(written.markdown, "# A\nb");
    assert_eq!(note_of(&bundle).await?, "# A\nb");
    let doc = engine.get_document(INC).ok_or("document")?;
    assert!(!doc.is_write_back_pending);
    assert!(doc.edit_log.is_empty());
    assert_eq!(doc.written_markdown.as_deref(), Some("# A\nb"));

    let again = engine.write_back(INC).await?;
    assert!(!again.is_note_written);
    assert_eq!(again.markdown, "# A\nb");
    assert_eq!(engine.compact(INC).await?, 0);
    Ok(())
}

async fn writing_back_keeps_a_note_written_elsewhere_since() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    edit(&bundle, "+local", "# A\nlocal", USER_A).await?;
    write_note_elsewhere(&bundle, "# B").await?;

    let written = engine.write_back(INC).await?;
    assert!(written.is_note_written);
    assert_eq!(written.markdown, "# B\n\n# A\nlocal");
    assert_eq!(note_of(&bundle).await?, "# B\n\n# A\nlocal");
    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!(doc.written_markdown.as_deref(), Some("# B\n\n# A\nlocal"));
    // The session started from what was written then; the note written elsewhere is
    // not the session's doing.
    assert_eq!(doc.editing_started_markdown.as_deref(), Some("# B"));
    assert!(!doc.is_write_back_pending);
    Ok(())
}

async fn edits_that_leave_the_note_as_it_was_write_no_note() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    edit(&bundle, "+b", "# B", USER_A).await?;
    edit(&bundle, "-b", "# A", USER_A).await?;

    let written = engine.write_back(INC).await?;
    assert!(!written.is_note_written);
    assert_eq!(written.markdown, "# A");
    assert_eq!(note_of(&bundle).await?, "# A");
    // Written back all the same: nothing waits.
    let doc = engine.get_document(INC).ok_or("document")?;
    assert!(!doc.is_write_back_pending);
    assert!(doc.edit_log.is_empty());
    Ok(())
}

async fn a_postmortem_nobody_opened_has_nothing_to_fold_write_back_or_close() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    assert_eq!(engine.compact(INC).await?, 0);
    let written = engine.write_back(INC).await?;
    assert!(!written.is_note_written);
    assert_eq!(written.write_source, WriteSource::PostmortemEditor);
    assert_eq!(written.markdown, "");
    assert!(engine.close_editing_session(INC, true).await?.is_none());
    assert!(engine.get_document(INC).is_none());
    assert_eq!(note_of(&bundle).await?, "# A");
    assert!(bundle.1.list_feed_items("Incident", INC).await?.is_empty());
    Ok(())
}

async fn a_session_closes_once_nobody_has_edited_for_two_minutes() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    assert!(engine.close_editing_session(INC, true).await?.is_none());
    edit(&bundle, "+b", "# A\nb", USER_A).await?;
    edit(&bundle, "+c", "# A\nbc", USER_B).await?;

    bundle.5.set(t0()? + Duration::milliseconds(119_999));
    assert!(engine.close_editing_session(INC, false).await?.is_none());
    // Not closed, but written back.
    assert_eq!(note_of(&bundle).await?, "# A\nbc");

    bundle.5.set(t0()? + Duration::minutes(2));
    let closed = engine
        .close_editing_session(INC, false)
        .await?
        .ok_or("closed")?;
    assert_eq!(closed.project_id, PROJ);
    assert_eq!(closed.incident_id, INC);
    assert_eq!(closed.markdown_before, "# A");
    assert_eq!(closed.markdown_after, "# A\nbc");
    assert_eq!(closed.editor_user_ids, vec![USER_A, USER_B]);
    assert!(closed.feed_emitted);
    let feed = bundle.1.list_feed_items("Incident", INC).await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].user_id.as_deref(), Some(USER_B));

    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!(doc.editing_started_at, None);
    assert_eq!(doc.editing_started_markdown, None);
    assert!(doc.editing_user_ids.is_empty());
    // A session closes once.
    assert!(engine.close_editing_session(INC, true).await?.is_none());
    assert_eq!(bundle.1.list_feed_items("Incident", INC).await?.len(), 1);
    Ok(())
}

async fn a_session_that_changed_the_postmortem_is_a_postmortem_note_in_the_feed() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    edit(&bundle, "+b", "# A\nb", USER_A).await?;
    let closed_at = t0()? + Duration::minutes(5);
    bundle.5.set(closed_at);
    engine
        .close_editing_session(INC, false)
        .await?
        .ok_or("closed")?;

    let feed = bundle.1.list_feed_items("Incident", INC).await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].event_type, "PostmortemNote");
    assert_eq!(feed[0].project_id, PROJ);
    assert_eq!(feed[0].record_kind, "Incident");
    assert_eq!(feed[0].record_id, INC);
    assert_eq!(feed[0].user_id.as_deref(), Some(USER_A));
    assert_eq!(feed[0].created_at, closed_at);
    Ok(())
}

async fn a_session_whose_edits_cancel_out_closes_without_a_feed_item() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    edit(&bundle, "+b", "# B", USER_A).await?;
    edit(&bundle, "-b", "# A", USER_A).await?;

    let closed = engine
        .close_editing_session(INC, true)
        .await?
        .ok_or("closed")?;
    assert_eq!(closed.markdown_before, closed.markdown_after);
    assert!(!closed.feed_emitted);
    assert!(bundle.1.list_feed_items("Incident", INC).await?.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// What a document keeps, and for how long (#13875)
// ---------------------------------------------------------------------------

/// Keeps an edit by `USER_A` of `update`, leaving the document saying "# A": whether it
/// changed the document.
async fn edit_bytes(bundle: &TwinBundle, update: Vec<u8>) -> Result<bool, DomainError> {
    bundle
        .0
        .postmortem_engine
        .apply_edit(
            INC,
            update,
            Some("# A".to_string()),
            Some(USER_A.to_string()),
            Vec::new(),
        )
        .await
        .map(|kept| kept.is_changed)
}

/// What `applyUpdate` refuses for its size, `PostmortemDocumentRefusal.TooLarge`.
fn too_large(message: &str) -> DomainError {
    DomainError::BadData(message.to_string())
}

async fn an_edit_over_four_mib_is_refused_before_anything_else() -> TestResult {
    assert_eq!(MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES, 4 * 1024 * 1024);
    assert_eq!(
        POSTMORTEM_EDIT_TOO_LARGE,
        "This edit is too large to keep. Paste less at once, then try again."
    );
    let bundle = with_note("# A").await?;
    let over = vec![b'y'; MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES + 1];
    // Before the document is looked for: as Node, too large, not "not joined".
    let refused = edit_bytes(&bundle, over.clone())
        .await
        .err()
        .ok_or("too large")?;
    assert_eq!(refused.to_string(), POSTMORTEM_EDIT_TOO_LARGE);

    bundle.0.postmortem_engine.open_document(INC).await?;
    let refused = bundle
        .0
        .postmortem_engine
        .apply_edit(INC, over, None, None, Vec::new())
        .await
        .err()
        .ok_or("too large")?;
    assert_eq!(refused, too_large(POSTMORTEM_EDIT_TOO_LARGE));
    assert!(edit_bytes(&bundle, vec![b'y'; MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES]).await?);
    Ok(())
}

async fn an_edit_that_would_take_the_document_over_sixteen_mib_is_refused() -> TestResult {
    assert_eq!(MAX_POSTMORTEM_DOCUMENT_BYTES, 16 * 1024 * 1024);
    assert_eq!(
        POSTMORTEM_DOCUMENT_TOO_LARGE,
        "This postmortem is too large to keep editing. Remove some of it, or move long logs to attachments."
    );
    let note = "x".repeat(MAX_POSTMORTEM_DOCUMENT_BYTES - MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES - 2);
    let bundle = with_note(&note).await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    assert!(edit_bytes(&bundle, b"+a".to_vec()).await?);
    // The document with its log and the edit at the limit: kept.
    assert!(edit_bytes(&bundle, vec![b'y'; MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES]).await?);

    let refused = edit_bytes(&bundle, b"+b".to_vec())
        .await
        .err()
        .ok_or("over")?;
    assert_eq!(refused, too_large(POSTMORTEM_DOCUMENT_TOO_LARGE));
    // The log is folded all the same, as Node keeps its fold.
    let doc = engine.get_document(INC).ok_or("document")?;
    assert!(doc.edit_log.is_empty());
    assert_eq!((doc.pending_edit_count, doc.pending_edit_bytes), (0, 0));
    assert_eq!(doc.state.len(), MAX_POSTMORTEM_DOCUMENT_BYTES);
    assert_eq!(doc.version, 2);
    assert_eq!(doc.seen_update_digests.len(), 2);

    // A note written elsewhere replaces the document: the edit refused was never kept.
    write_note_elsewhere(&bundle, "# B").await?;
    engine.open_document(INC).await?;
    assert!(edit_bytes(&bundle, b"+b".to_vec()).await?);
    Ok(())
}

async fn the_same_edit_is_told_among_the_latest_thousand_only() -> TestResult {
    assert_eq!(POSTMORTEM_SEEN_UPDATES_KEPT, 1000);
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    for n in 0..=POSTMORTEM_SEEN_UPDATES_KEPT {
        assert!(edit_bytes(&bundle, format!("e{n}").into_bytes()).await?);
    }
    let doc = engine.get_document(INC).ok_or("document")?;
    assert_eq!(doc.seen_update_digests.len(), POSTMORTEM_SEEN_UPDATES_KEPT);
    assert!(!edit_bytes(&bundle, b"e1000".to_vec()).await?);
    assert!(!edit_bytes(&bundle, b"e1".to_vec()).await?);
    // The first fell out of the latest thousand.
    assert!(edit_bytes(&bundle, b"e0".to_vec()).await?);
    Ok(())
}

/// The documents the engine holds, and the row locks.
fn held(engine: &impl std::fmt::Debug, docs: usize) -> bool {
    format!("{engine:?}")
        == format!("PostmortemDocumentEngine {{ open_docs: {docs}, row_locks: 0 }}")
}

async fn a_postmortem_nobody_is_in_is_let_go_as_another_is_opened() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    bundle.5.set(t0()? + Duration::milliseconds(119_999));
    engine.open_document(OTHER_INC).await?;
    assert!(held(engine.as_ref(), 2));

    // Two minutes since it was opened, with nothing waiting in it.
    bundle.5.set(t0()? + Duration::minutes(2));
    engine.open_document(OTHER_INC).await?;
    assert!(held(engine.as_ref(), 1));
    assert!(engine.get_document(INC).is_none());
    let refused = edit_bytes(&bundle, b"+b".to_vec())
        .await
        .err()
        .ok_or("let go")?;
    assert_eq!(
        refused,
        DomainError::BadData(POSTMORTEM_NOT_JOINED.to_string())
    );
    // Opened again from the incident's note, as the first time.
    write_note_elsewhere(&bundle, "# B").await?;
    let opened = engine.open_document(INC).await?.ok_or("opened")?;
    assert!(!opened.merged_external_note);
    assert_eq!(opened.markdown, "# B");
    assert_eq!(engine.get_document(INC).ok_or("document")?.version, 1);
    Ok(())
}

async fn a_postmortem_with_edits_or_a_session_open_is_kept() -> TestResult {
    let bundle = with_note("# A").await?;
    let engine = &bundle.0.postmortem_engine;
    engine.open_document(INC).await?;
    bundle.5.set(t0()? + Duration::minutes(1));
    assert!(edit(&bundle, "+b", "# A\nb", USER_A).await?);

    // Edits not written back yet.
    bundle.5.set(t0()? + Duration::minutes(10));
    engine.open_document(OTHER_INC).await?;
    assert!(held(engine.as_ref(), 2));
    // Written back, but the editing session still open.
    engine.write_back(INC).await?;
    engine.open_document(OTHER_INC).await?;
    assert!(held(engine.as_ref(), 2));

    // Closed: let go two minutes after the last edit or open, whichever came later.
    bundle.5.set(t0()? + Duration::minutes(20));
    engine.open_document(INC).await?;
    bundle.5.set(t0()? + Duration::minutes(21));
    assert!(edit(&bundle, "+c", "# A\nbc", USER_A).await?);
    engine
        .close_editing_session(INC, true)
        .await?
        .ok_or("closed")?;
    bundle
        .5
        .set(t0()? + Duration::minutes(23) - Duration::milliseconds(1));
    engine.open_document(OTHER_INC).await?;
    assert!(held(engine.as_ref(), 2));
    bundle.5.set(t0()? + Duration::minutes(23));
    engine.open_document(OTHER_INC).await?;
    assert!(held(engine.as_ref(), 1));
    assert_eq!(note_of(&bundle).await?, "# A\nbc");
    Ok(())
}

// ---------------------------------------------------------------------------
// Public note approval guards and the feed helpers
// ---------------------------------------------------------------------------

async fn an_internal_note_has_no_approval() -> TestResult {
    let bundle = with_note("").await?;
    let engine = &bundle.0.approval_engine;
    assert_eq!(format!("{engine:?}"), "PublicNoteApprovalEngine");
    let props = user_in(USER_A, PROJ, &["ProjectOwner"]);
    for kind in [NoteKind::IncidentInternalNote, NoteKind::AlertInternalNote] {
        let refused = engine
            .decide(kind, INC, true, "", &props, &[])
            .await
            .err()
            .ok_or("an internal note has no approval")?;
        assert_eq!(
            refused,
            DomainError::BadData(
                "Internal notes are not approved: only public notes are.".to_string()
            )
        );
    }
    Ok(())
}

async fn no_state_changes_make_no_feed_items() -> TestResult {
    let bundle = with_note("").await?;
    create_state_change_feed_items(bundle.1.as_ref(), PROJ, "Incident", Vec::new(), t0()?).await?;
    assert!(bundle.1.list_feed_items("Incident", INC).await?.is_empty());
    Ok(())
}

ou_domain_incidents::twin_tests!(
    a_postmortem_opens_from_the_incident_note_the_first_time,
    an_opened_postmortem_holds_the_edits_waiting_in_its_log,
    a_note_written_elsewhere_replaces_a_document_with_nothing_waiting,
    a_note_written_elsewhere_goes_in_front_of_edits_not_written_back,
    an_empty_edit_or_one_kept_already_changes_nothing,
    an_edit_without_markdown_or_editor_is_kept_and_names_nobody,
    the_first_edit_to_mention_someone_names_who_mentioned_them,
    an_edit_to_a_postmortem_nobody_opened_is_refused,
    edits_are_written_back_once_as_the_postmortem_editor,
    writing_back_keeps_a_note_written_elsewhere_since,
    edits_that_leave_the_note_as_it_was_write_no_note,
    a_postmortem_nobody_opened_has_nothing_to_fold_write_back_or_close,
    a_session_closes_once_nobody_has_edited_for_two_minutes,
    a_session_that_changed_the_postmortem_is_a_postmortem_note_in_the_feed,
    a_session_whose_edits_cancel_out_closes_without_a_feed_item,
    an_edit_over_four_mib_is_refused_before_anything_else,
    an_edit_that_would_take_the_document_over_sixteen_mib_is_refused,
    the_same_edit_is_told_among_the_latest_thousand_only,
    a_postmortem_nobody_is_in_is_let_go_as_another_is_opened,
    a_postmortem_with_edits_or_a_session_open_is_kept,
    an_internal_note_has_no_approval,
    no_state_changes_make_no_feed_items,
);

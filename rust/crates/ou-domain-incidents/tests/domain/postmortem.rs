//! The postmortem document engine, the public note approval engine's guards and
//! the feed helpers (src/postmortem.rs). The document engine stands in for
//! IncidentPostmortemDocumentService without Yjs; where it follows that service,
//! these tests pin what the service does.

use crate::common::{at, in_memory, incident, user_in, AnyError, TestResult, PROJ, USER_A, USER_B};
use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::postmortem::{create_state_change_feed_items, POSTMORTEM_NOT_JOINED};
use ou_domain_incidents::state::{
    DomainError, InMemoryIncidentsBundle, IncidentsStore, NoteKind, WriteSource,
};

const INC: &str = "1ac1de00-0000-4000-8000-000000000001";
const OTHER_INC: &str = "1ac1de00-0000-4000-8000-000000000002";

fn t0() -> Result<DateTime<Utc>, AnyError> {
    at(2026, 3, 2, 9, 0)
}

/// The in-memory domain at `t0`, holding incident `INC` whose postmortem note is `note`,
/// and `OTHER_INC` with no note.
async fn with_note(note: &str) -> Result<InMemoryIncidentsBundle, AnyError> {
    let bundle = in_memory();
    bundle.5.set(t0()?);
    let mut record = incident(INC, t0()?);
    record.postmortem_note = note.to_string();
    bundle.1.upsert_incident(record).await?;
    bundle.1.upsert_incident(incident(OTHER_INC, t0()?)).await?;
    Ok(bundle)
}

/// Writes `note` to the incident as the API would: somewhere other than the editor.
async fn write_note_elsewhere(bundle: &InMemoryIncidentsBundle, note: &str) -> TestResult {
    let mut record = bundle.1.get_incident(INC).await?.ok_or("incident")?;
    record.postmortem_note = note.to_string();
    bundle.1.upsert_incident(record).await?;
    Ok(())
}

async fn note_of(bundle: &InMemoryIncidentsBundle) -> Result<String, AnyError> {
    Ok(bundle
        .1
        .get_incident(INC)
        .await?
        .ok_or("incident")?
        .postmortem_note)
}

/// Keeps an edit by `user` that leaves the document saying `markdown`.
async fn edit(
    bundle: &InMemoryIncidentsBundle,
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

#[tokio::test]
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
    assert!(format!("{engine:?}").contains("open_docs: 1"));
    Ok(())
}

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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
// Public note approval guards and the feed helpers
// ---------------------------------------------------------------------------

#[tokio::test]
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

#[tokio::test]
async fn no_state_changes_make_no_feed_items() -> TestResult {
    let bundle = with_note("").await?;
    create_state_change_feed_items(bundle.1.as_ref(), PROJ, "Incident", Vec::new(), t0()?).await?;
    assert!(bundle.1.list_feed_items("Incident", INC).await?.is_empty());
    Ok(())
}

//! The public note approval engine's guards and the feed helpers (`src/postmortem.rs`).

use crate::common::{at, in_memory, incident, user_in, AnyError, TestResult, PROJ, USER_A};
use chrono::{DateTime, Utc};
use ou_domain_incidents::postmortem::create_state_change_feed_items;
use ou_domain_incidents::state::{DomainError, NoteKind};
use ou_domain_incidents::testing::TwinBundle;

const INC: &str = "1ac1de00-0000-4000-8000-000000000001";

fn t0() -> Result<DateTime<Utc>, AnyError> {
    at(2026, 3, 2, 9, 0)
}

async fn with_note(note: &str) -> Result<TwinBundle, AnyError> {
    let bundle = in_memory();
    bundle.5.set(t0()?);
    let mut record = incident(INC, t0()?);
    record.postmortem_note = note.to_string();
    bundle.1.upsert_incident(record).await?;
    Ok(bundle)
}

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
    an_internal_note_has_no_approval,
    no_state_changes_make_no_feed_items,
);

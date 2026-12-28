//! `FileOwnership`'s check of a note's attachment.

use crate::state::{DomainError, FileRecord, IncidentsStore};

/// Enforces `FileOwnership.findProjectAttachment`: verifies `file_id` is listed in
/// `attached_file_ids` AND that the stored file belongs to `project_id`. Masks all failures
/// as `404 Attachment not found`.
pub async fn find_project_attachment(
    store: &dyn IncidentsStore,
    attached_file_ids: &[String],
    file_id: &str,
    project_id: &str,
) -> Result<FileRecord, DomainError> {
    if !attached_file_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(file_id))
    {
        return Err(DomainError::NotFound("Attachment not found".to_string()));
    }
    let file = store
        .get_file(file_id)
        .await?
        .filter(|f| f.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotFound("Attachment not found".to_string()))?;
    Ok(file)
}

//! The pictures in an incident's rich text fields. They are the project's alone until a message to
//! subscribers carries the field: whoever gets it is not signed in, and still has to see them.

use super::pages::PageTemplate;
use super::EventNotificationPayload;
use crate::executors::incident_custom_fields::IncidentCustomField;
use ou_db_pg::PgService;
use std::collections::HashSet;
use tokio::sync::Mutex;
use uuid::Uuid;

/// The rich text fields of one notification, and those that a message carried already.
pub(super) struct FieldPictures<'a> {
    project_id: Uuid,
    fields: Vec<(&'a IncidentCustomField, &'a str)>,
    shown: Mutex<HashSet<&'a str>>,
}

impl<'a> FieldPictures<'a> {
    pub(super) fn of(payload: &'a EventNotificationPayload) -> Self {
        let fields = payload.incident_custom_fields.0.iter();
        Self {
            project_id: payload.project_id,
            fields: fields
                .filter_map(|field| Some((field, field.rich_text()?)))
                .collect(),
            shown: Mutex::default(),
        }
    }

    /// Makes the pictures public that the next message carries (`recordIncludedFieldsSent`,
    /// `recordFieldsUsedBy`): one written with a page's `template` carries the fields it places,
    /// any other those the project included. To be called before the message goes out, which
    /// waits here while another one of the same pictures does this.
    ///
    /// A subject and a text message hold a picture's words alone, and show none.
    pub(super) async fn show(&self, service: &PgService, template: Option<&PageTemplate>) {
        if self.fields.is_empty() {
            return;
        }
        let placed = template.map(PageTemplate::fields_in_body);
        let mut shown = self.shown.lock().await;
        for (field, text) in &self.fields {
            let is_carried = match &placed {
                Some(placed) => placed.contains(field.key()),
                None => field.is_included,
            };
            if is_carried && shown.insert(field.key()) {
                service.publish_images(self.project_id, text).await;
            }
        }
    }
}

//! The lines of the cloud resources OneUptime archives by itself, because nothing shows them any
//! more or their cloud account no longer has them, and brings back once they are seen again.
//!
//! It writes many of them in one statement, where no hook runs, and tells of each here: whoever
//! looks for a resource later reads in its Feed when it went, and why.

use super::{in_database, Named, ResourceFeedHooks};
use crate::feed::{create_feed_item, FeedItem, BLUE_500, YELLOW_500};
use crate::DashboardUrl;
use ou_db_pg::PgService;
use sqlx::PgPool;
use uuid::Uuid;

/// Why OneUptime archived a cloud resource by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhyArchived {
    /// Nothing has shown it for this many days.
    NotSeenForDays(i64),
    /// Its cloud account was listed, and no longer has it.
    GoneFromItsAccount,
}

/// What a line says of a resource.
struct Says<'a> {
    event: &'static str,
    color: &'static str,
    /// What it says before and after the resource's name.
    words: [&'a str; 2],
    /// What it says beside.
    more: Option<String>,
}

/// Writes the line of each of `resources`, a project's id and the resource's, that OneUptime
/// archived by itself. One that cannot be written is logged.
pub async fn write_archived_lines(
    service: &PgService,
    dashboard_url: &DashboardUrl,
    resources: &[(Uuid, Uuid)],
    why: WhyArchived,
) {
    let (words, reason) = match why {
        WhyArchived::NotSeenForDays(days) => {
            let unit = if days == 1 { "day" } else { "days" };
            (
                format!(" was automatically archived - not seen for {days} {unit}."),
                format!("No metrics and no listing of its cloud account have shown it for {days} {unit}."),
            )
        }
        WhyArchived::GoneFromItsAccount => (
            " was automatically archived - its cloud account no longer has it.".to_string(),
            "Its cloud account was listed, and it was not there any more.".to_string(),
        ),
    };
    let more = format!("{reason} It keeps its labels, owners and history, and is restored automatically as soon as it is seen again.");
    let says = Says {
        event: "Archived",
        color: YELLOW_500,
        words: ["🗄️ ", &words],
        more: Some(more),
    };
    write_lines(service, dashboard_url, resources, says).await;
}

/// [`write_archived_lines`], for a path that holds only the database.
pub async fn write_archived_lines_in(pool: &PgPool, resources: &[(Uuid, Uuid)], why: WhyArchived) {
    let (service, dashboard_url) = in_database(pool);
    write_archived_lines(&service, &dashboard_url, resources, why).await;
}

/// Writes the line of each of `resources`, a project's id and the resource's, that OneUptime had
/// archived by itself and brought back. One that cannot be written is logged.
pub async fn write_restored_lines(
    service: &PgService,
    dashboard_url: &DashboardUrl,
    resources: &[(Uuid, Uuid)],
) {
    let says = Says {
        event: "Restored",
        color: BLUE_500,
        words: [
            "♻️ ",
            " was restored from the archive automatically - it was seen again.",
        ],
        more: None,
    };
    write_lines(service, dashboard_url, resources, says).await;
}

async fn write_lines(
    service: &PgService,
    dashboard_url: &DashboardUrl,
    resources: &[(Uuid, Uuid)],
    says: Says<'_>,
) {
    let Some(hooks) = ResourceFeedHooks::of("CloudResource", dashboard_url) else {
        return;
    };
    for (project_id, record_id) in resources {
        let (project_id, record_id) = (project_id.to_string(), record_id.to_string());
        let link = match hooks.link(service, &project_id, &record_id).await {
            Ok(link) => link,
            Err(error) => {
                tracing::error!(
                    "CloudResource: the line of {record_id}, archived or restored by OneUptime, was not written: {error}"
                );
                continue;
            }
        };
        let named = Named {
            record_id,
            project_id,
            link,
        };
        let line = FeedItem {
            more_information_in_markdown: says.more.clone(),
            ..hooks.line(&named, says.event, says.color, says.words)
        };
        create_feed_item(service, hooks.resource.feed, line).await;
    }
}

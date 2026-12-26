//! A change's lines on its resource's and its account's timelines (Node's
//! `CloudSavingsFeed.ts`): proposed, made, failed, dismissed, undone. A line is a side
//! effect of what happened: it never fails the change it describes.

use super::runner::{ActionRow, ORIGIN_SCHEDULE};
use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownText};
use sqlx::PgPool;
use uuid::Uuid;

/// What happened to a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedEvent {
    /// Proposed to an owner.
    Proposed,
    /// Made.
    Applied,
    /// Failed, or its undo did.
    Failed,
    /// Dismissed by a person.
    Dismissed,
    /// Taken back.
    Undone,
}

impl FeedEvent {
    /// The event type both timelines store (`CloudResourceFeedEventType`,
    /// `CloudAccountFeedEventType`).
    pub fn event_type(self) -> &'static str {
        match self {
            Self::Proposed => "SavingsActionProposed",
            Self::Applied => "SavingsActionApplied",
            Self::Failed => "SavingsActionFailed",
            Self::Dismissed => "SavingsActionDismissed",
            Self::Undone => "SavingsActionUndone",
        }
    }

    /// The line's color (`BrandColors`).
    pub fn color(self) -> &'static str {
        match self {
            Self::Proposed => "#3b82f6",
            Self::Applied => "#22c55e",
            Self::Failed => "#ef4444",
            Self::Dismissed => "#6b7280",
            Self::Undone => "#ffbf53",
        }
    }
}

/// A kind's title (`CLOUD_SAVINGS_ACTION_TITLES`).
pub fn title_of(kind: &str) -> &str {
    match kind {
        "StopInstance" => "Stop Instance",
        "StopDatabase" => "Stop Database",
        "ChangeVolumeType" => "Change Volume Type",
        "DeleteVolume" => "Delete Disk",
        "DeleteSnapshot" => "Delete Snapshot",
        "DeleteImage" => "Delete Image",
        "ReleaseAddress" => "Release Address",
        "ResizeInstance" => "Resize Instance",
        "ResizeDatabase" => "Resize Database",
        other => other,
    }
}

/// "12.50 USD": a figure and its currency, as a feed line writes money.
pub fn format_money(amount: f64, currency: &str) -> String {
    let rounded = (amount * 100.0).round() / 100.0;
    let currency = if currency.trim().is_empty() {
        "USD".to_string()
    } else {
        currency.to_uppercase()
    };
    format!("{rounded:.2}\u{00A0}{currency}")
}

/// How the change is taken back, or that it cannot be: the line's last sentence.
pub fn undo_sentence(action: &ActionRow) -> &'static str {
    if action.cloud_off_hours_schedule_id.is_some() {
        return "The schedule starts it again when working hours begin.";
    }
    match action.undo.as_str() {
        "Undoable" => "Undo it from Cloud > Savings or this resource's page.",
        "FromSnapshot" => "Undo makes the disk again from its final snapshot.",
        _ => "It cannot be undone.",
    }
}

/// The line, escaped for the timeline (`getFeedMarkdown`).
pub fn markdown(event: FeedEvent, action: &ActionRow, detail: Option<&str>) -> String {
    let title = title_of(&action.kind);
    let resource = action
        .resource_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&action.resource_id);
    let saves = format_money(action.monthly_savings, &action.currency);
    let detail = detail
        .or(action.summary.as_deref())
        .unwrap_or("")
        .trim()
        .to_string();
    let by_whom: MarkdownText = if action.origin == ORIGIN_SCHEDULE {
        FeedMarkdown::builder()
            .lit("by an off-hours schedule")
            .build()
    } else if let Some(rule) = action
        .auto_remediation_rule_name
        .as_deref()
        .filter(|rule| !rule.is_empty() && action.approved_by_user_id.is_none())
    {
        FeedMarkdown::builder()
            .lit("without asking, as the AI rule **")
            .text(rule)
            .lit("** allows")
            .build()
    } else {
        FeedMarkdown::builder()
            .lit("on its owner's approval")
            .build()
    };
    let line = match event {
        FeedEvent::Proposed => FeedMarkdown::builder()
            .lit("**")
            .text(title)
            .lit("** proposed for ")
            .text(resource)
            .lit(", to save ")
            .text(&saves)
            .lit(" a month. It waits for an owner of the resource to approve it.")
            .build(),
        FeedEvent::Applied => FeedMarkdown::builder()
            .lit("**")
            .text(title)
            .lit("** made ")
            .markdown(&by_whom)
            .lit(": ")
            .text(&detail)
            .lit(" ")
            .text(undo_sentence(action))
            .build(),
        FeedEvent::Failed => FeedMarkdown::builder()
            .lit("**")
            .text(title)
            .lit("** on ")
            .text(resource)
            .lit(" failed: ")
            .text(&detail)
            .build(),
        FeedEvent::Dismissed => match action
            .dismiss_reason
            .as_deref()
            .filter(|reason| !reason.is_empty())
        {
            Some(reason) => FeedMarkdown::builder()
                .lit("**")
                .text(title)
                .lit("** for ")
                .text(resource)
                .lit(" was dismissed: ")
                .text(reason)
                .build(),
            None => FeedMarkdown::builder()
                .lit("**")
                .text(title)
                .lit("** for ")
                .text(resource)
                .lit(" was dismissed.")
                .build(),
        },
        FeedEvent::Undone => FeedMarkdown::builder()
            .lit("**")
            .text(title)
            .lit("** was undone: ")
            .text(&detail)
            .build(),
    };
    line.into_string()
}

/// Writes the line on the resource's and the account's timelines; a failure is logged.
pub async fn write(
    pool: &PgPool,
    event: FeedEvent,
    action: &ActionRow,
    detail: Option<&str>,
    user_id: Option<Uuid>,
    now: DateTime<Utc>,
) {
    let line = markdown(event, action, detail);
    if let Some(resource_id) = action.cloud_resource_id {
        let written = sqlx::query(
            r#"INSERT INTO "CloudResourceFeed"
               ("_id", "version", "projectId", "cloudResourceId", "feedInfoInMarkdown",
                "cloudResourceFeedEventType", "displayColor", "userId", "postedAt",
                "createdAt", "updatedAt", "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $8, $8, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(action.project_id)
        .bind(resource_id)
        .bind(&line)
        .bind(event.event_type())
        .bind(event.color())
        .bind(user_id)
        .bind(now)
        .execute(pool)
        .await;
        if let Err(error) = written {
            tracing::error!(
                "Cloud savings: could not write the timeline of action {}: {error}",
                action.id
            );
        }
    }
    let written = sqlx::query(
        r#"INSERT INTO "CloudAccountFeed"
           ("_id", "version", "projectId", "cloudAccountId", "feedInfoInMarkdown",
            "cloudAccountFeedEventType", "displayColor", "userId", "postedAt",
            "createdAt", "updatedAt", "createdByActorType")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $8, $8, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(action.project_id)
    .bind(action.cloud_account_id)
    .bind(&line)
    .bind(event.event_type())
    .bind(event.color())
    .bind(user_id)
    .bind(now)
    .execute(pool)
    .await;
    if let Err(error) = written {
        tracing::error!(
            "Cloud savings: could not write the timeline of action {}: {error}",
            action.id
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_is_two_places_and_a_currency() {
        assert_eq!(format_money(12.5, "usd"), "12.50\u{00A0}USD");
        assert_eq!(format_money(0.0, ""), "0.00\u{00A0}USD");
    }

    #[test]
    fn titles_are_nodes() {
        assert_eq!(title_of("StopInstance"), "Stop Instance");
        assert_eq!(title_of("DeleteVolume"), "Delete Disk");
    }
}

//! What is told of an AI agent that was reset: when and by whom in the audit log of the resource
//! it works for, and the same in the resource's feed, with what happens next.

use super::ai_access_status::iso_ms;
use super::ai_access_types::{AiResourceKind, KUBERNETES_AI_AGENT_DISPLAY_NAME};
use super::rbac::pg_service_for;
use crate::monitors_probes::dashboard_url_of;
use crate::state::CoreDomainState;
use chrono::Utc;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, user_markdown, FeedItem, BLUE_500};
use ou_model_hooks::resource_ai_access::settings::Place;
use ou_model_hooks::resource_ai_access::AiResourceType;
use serde_json::{json, Map};
use sqlx::PgPool;
use uuid::Uuid;

/// An AI agent whose key was just taken from it.
#[derive(Debug, Clone, Copy)]
pub(super) struct ResetAgent {
    pub(super) agent_id: Uuid,
    /// The kind of resource it works for; none for a Kubernetes cluster.
    pub(super) kind: Option<AiResourceKind>,
    pub(super) resource_id: Uuid,
    pub(super) project_id: Uuid,
}

impl ResetAgent {
    /// Tells that `props` reset it. The agent is reset by then: what cannot be written is logged.
    pub(super) async fn tell(
        self,
        state: &CoreDomainState,
        pool: &PgPool,
        props: &InteractionProps,
    ) {
        let Some(place) = self.place() else {
            return;
        };
        let service = pg_service_for(state, pool);
        self.stamp(place, &service, props).await;
        let by = self.person(state, &service, props).await;
        let Some(feed) = place.feed() else {
            return;
        };
        let item = FeedItem {
            record_id: self.resource_id.to_string(),
            project_id: self.project_id.to_string(),
            event_type: format!("{}Updated", place.table()),
            feed_info_in_markdown: self.line(&by).into_string(),
            more_information_in_markdown: Some(self.details().into_string()),
            display_color: Some(BLUE_500.to_string()),
            user_id: props.user_id.clone(),
            ..FeedItem::default()
        };
        create_feed_item(&service, feed, item).await;
    }

    fn place(self) -> Option<Place> {
        match self.kind {
            None => Some(Place::KubernetesCluster),
            Some(kind) => AiResourceType::from_name(kind.as_str()).map(Place::Resource),
        }
    }

    fn name(self) -> &'static str {
        self.kind.map_or(
            KUBERNETES_AI_AGENT_DISPLAY_NAME,
            AiResourceKind::agent_display_name,
        )
    }

    /// Stamps the resource with when it was, told in the resource's audit log by whoever did it
    /// (`AiAgentResetAuditLog.record`): the agent's own row is what the agent reports, which the
    /// log leaves out.
    async fn stamp(self, place: Place, service: &PgService, props: &InteractionProps) {
        let Some(table) = find_table(place.table()) else {
            return;
        };
        let stamped = service
            .update_columns_as_change_by(
                table,
                (self.resource_id, self.project_id),
                Map::from_iter([("aiAgentResetAt".to_string(), json!(iso_ms(Utc::now())))]),
                &["aiAgentResetAt"],
                props,
            )
            .await;
        if let Err(error) = stamped {
            tracing::error!(
                project_id = %self.project_id,
                "AI agent reset: could not stamp the reset on {} {}: {error}",
                place.table(),
                self.resource_id
            );
        }
    }

    /// Who reset it, as a feed names them; nothing for nobody, or when that cannot be read.
    async fn person(
        self,
        state: &CoreDomainState,
        service: &PgService,
        props: &InteractionProps,
    ) -> MarkdownText {
        let Some(user_id) = props.user_id.as_deref() else {
            return MarkdownText::default();
        };
        let (dashboard, project_id) = (dashboard_url_of(state), self.project_id.to_string());
        let person = user_markdown(service, &dashboard, user_id, Some(&project_id)).await;
        person.unwrap_or_else(|error| {
            tracing::error!(%project_id, "AI agent reset: could not name user {user_id}: {error}");
            MarkdownText::default()
        })
    }

    /// What the feed says. A cloud account's agent comes back only with a new key of its
    /// account's; every other registers again by itself.
    fn line(self, by: &MarkdownText) -> MarkdownText {
        let by = if by.is_empty() {
            MarkdownText::default()
        } else {
            FeedMarkdown::template(&[" by **", "**"], &[MarkdownArg::Markdown(by)])
        };
        let (name, by) = (MarkdownArg::Text(self.name()), MarkdownArg::Markdown(&by));
        match self.kind.filter(|kind| kind.is_cloud_account()) {
            Some(account) => FeedMarkdown::template(
                &[
                    "\u{1F504} The ",
                    " was reset",
                    ". Its key no longer works, and it stays disconnected until its setup command runs again: Change on the ",
                    "'s AI agent page shows it, with a new key.",
                ],
                &[name, by, MarkdownArg::Text(account.sentence_name())],
            ),
            None => FeedMarkdown::template(
                &[
                    "\u{1F504} The ",
                    " was reset",
                    ". It reconnects on its own within a few minutes.",
                ],
                &[name, by],
            ),
        }
    }

    fn details(self) -> MarkdownText {
        FeedMarkdown::template(
            &["**Agent**: ", " (", ")"],
            &[
                MarkdownArg::Text(self.name()),
                MarkdownArg::Text(&self.agent_id.to_string()),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_agent_has_a_resource_with_a_feed() -> Result<(), String> {
        let reset = |kind| ResetAgent {
            agent_id: Uuid::nil(),
            kind,
            resource_id: Uuid::nil(),
            project_id: Uuid::nil(),
        };
        let mut kinds = vec![None];
        for known in AiResourceType::ALL {
            let kind = AiResourceKind::parse(known.name());
            kinds.push(Some(kind.ok_or_else(|| known.name().to_string())?));
        }
        for kind in kinds {
            let place = reset(kind).place().ok_or_else(|| format!("{kind:?}"))?;
            assert_eq!(
                place.table(),
                kind.map_or("KubernetesCluster", AiResourceKind::table_name)
            );
            assert!(place.feed().is_some(), "{kind:?}");
        }
        Ok(())
    }
}

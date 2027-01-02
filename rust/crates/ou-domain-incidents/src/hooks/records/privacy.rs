//! What a project's privacy rules make of a new record. They are asked before the record is
//! written, so that one they make private is private from the start: nobody else reads it, or is
//! told of it, not even for a moment.
//!
//! Where the rules cannot be read, the record is written private, and pages people as it would
//! have. Its create asks them again once it is written, and then its follow-up job does. Until
//! they are read, no channel hears of the record, and no rule puts it in an episode, declares an
//! incident from it or acts on it: those would take its privacy for its own.

use super::*;
use crate::hooks::feeds::extract_relation_ids;
use crate::rules::{
    apply_privacy_rules, plan_privacy_rules, privacy_rule_record, DraftRuleRecord, PrivacyOfNew,
    PrivateBy, PRIVACY_RULES_APPLIED, PRIVACY_RULES_UNCHECKED,
};
use ou_db_pg::data_check_health::refresh_checks_of_alerts;
use ou_db_pg::heap_future::boxed;
use ou_model_hooks::feed::has_feed_item;
use ou_model_hooks::record_follow_up::{IS_LAST_TRY, PRIVACY_RULES_UNREAD};

const PRIVACY_RULE_EXECUTED: &str = "PrivacyRuleExecuted";

/// Asks the project's privacy rules of `kind` about the record that `create_by` is about to write,
/// and makes it private when one of them says so, or when they cannot be read. One that is private
/// already asks none.
pub(super) async fn ask_privacy_rules(
    pool: Option<&PgPool>,
    kind: RuleRecordKind,
    create_by: &mut CreateBy,
) {
    // Only the rules say what they do, never the request.
    let misc = &mut create_by.misc_data_props;
    for said_by_server in [
        PRIVACY_RULES_APPLIED,
        PRIVACY_RULES_UNCHECKED,
        PRIVACY_RULES_UNREAD,
        IS_LAST_TRY,
    ] {
        misc.remove(said_by_server);
    }
    let is_private = create_by
        .data
        .get("isPrivate")
        .filter(|value| !value.is_null())
        .is_some_and(|value| to_stored_boolean(Some(value)) != Some(false));
    let privacy = match (pool, draft_of(create_by)) {
        _ if is_private => PrivacyOfNew::Rules(PrivateBy::default()),
        (Some(pool), Some(draft)) => boxed(|| PrivacyOfNew::of_draft(pool, kind, draft)).await,
        _ => return,
    };
    if privacy.is_private() {
        create_by
            .data
            .insert("isPrivate".to_string(), Value::Bool(true));
    }
    // One whose rules are still to be read is hidden once they say so: none of them may.
    if privacy.is_private_by_a_rule() {
        hide_from_status_pages(kind, &mut create_by.data);
    }
    privacy.hand_on(&mut create_by.misc_data_props);
}

/// The record that `create_by` is about to write, as the rules read one. None without a project.
fn draft_of(create_by: &CreateBy) -> Option<DraftRuleRecord> {
    let (data, props) = (&create_by.data, &create_by.props);
    let id = |columns: &[&str]| {
        columns
            .iter()
            .find_map(|column| Uuid::parse_str(&id_of(data, column)).ok())
    };
    let ids = |list: &str| -> Vec<Uuid> {
        extract_relation_ids(data.get(list))
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect()
    };
    let text = |column: &str| match data.get(column) {
        Some(Value::String(text)) => text.clone(),
        None | Some(Value::Null) => String::new(),
        Some(other) => other.to_string(),
    };
    let project_id = project_of(data, props.tenant_id.as_deref())?;
    // The creator is stamped on the record as it is written.
    let creator = props.user_id.as_deref();
    Some(DraftRuleRecord {
        project_id: Uuid::parse_str(&project_id).ok()?,
        title: text("title"),
        description: text("description"),
        severity_id: id(&[
            "incidentSeverityId",
            "incidentSeverity",
            "alertSeverityId",
            "alertSeverity",
        ]),
        created_by_user_id: creator
            .and_then(|id| Uuid::parse_str(id).ok())
            .or_else(|| id(&["createdByUserId", "createdByUser"])),
        label_ids: ids("labels"),
        monitor_ids: id(&["monitorId", "monitor"])
            .into_iter()
            .chain(ids("monitors"))
            .collect(),
        host_ids: ids("hosts"),
        k8s_cluster_ids: ids("kubernetesClusters"),
        docker_host_ids: ids("dockerHosts"),
        podman_host_ids: ids("podmanHosts"),
        service_ids: ids("services"),
    })
}

/// Whether the record's follow-up job goes on with the create for the last time.
pub(super) fn is_last_try(create_by: &CreateBy) -> bool {
    create_by.misc_data_props.get(IS_LAST_TRY) == Some(&Value::Bool(true))
}

/// Whether the privacy rules of the record that `create_by` wrote are still to be read.
pub(super) fn is_privacy_open(create_by: &CreateBy) -> bool {
    create_by.misc_data_props.contains_key(PRIVACY_RULES_UNREAD)
}

/// What is left to do about a new record's privacy once it is written, before anything is posted or
/// sent about it: rules that could not be read are asked again, and the record's feed names those
/// that made it private. What fails is left to the record's follow-up job. Its work is a future of
/// its own on the heap: a create that creates more (an alert's rule declaring an incident, which
/// starts an episode) runs it at every level, and none of them keeps it in its own frame.
pub(super) async fn settle_privacy(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    kinds: (FeedRecordKind, RuleRecordKind),
    record: &WorkspaceRecord,
    on_create: &mut OnCreate,
    created: &mut PgRow,
) {
    let (Some(pool), Ok(project_id), Ok(record_id)) = (
        pool,
        Uuid::parse_str(&record.project_id),
        Uuid::parse_str(&record.id),
    ) else {
        return;
    };
    let new = NewRecord {
        ctx,
        pool,
        kinds,
        record,
        project_id,
        record_id,
        is_resumed: on_create.resumed.is_some(),
    };
    let settled = boxed(|| new.settle(on_create, created)).await;
    on_create.steps_left.or_left(
        settled,
        (),
        "What a project's privacy rules make of a new record could not be settled",
    );
}

struct NewRecord<'a> {
    ctx: HookContext<'a>,
    pool: &'a PgPool,
    kinds: (FeedRecordKind, RuleRecordKind),
    record: &'a WorkspaceRecord,
    project_id: Uuid,
    record_id: Uuid,
    /// Whether an earlier run of the create may have done some of it.
    is_resumed: bool,
}

impl NewRecord<'_> {
    async fn settle(&self, on_create: &mut OnCreate, created: &mut PgRow) -> Result<(), DbError> {
        if is_privacy_open(&on_create.create_by) {
            let is_last_try = is_last_try(&on_create.create_by);
            let by = self.ask_again(is_last_try, created).await?;
            let misc = &mut on_create.create_by.misc_data_props;
            misc.remove(PRIVACY_RULES_UNREAD);
            PrivacyOfNew::Rules(by).hand_on(misc);
            record_follow_up::keep_misc_data(self.pool, self.record, misc).await;
        }
        let props = &on_create.create_by.props;
        match PrivateBy::handed_on(&on_create.create_by.misc_data_props) {
            Some(by) => self.tell_applied(&by, props).await,
            // Written by an earlier version, which asks the rules after that.
            None if self.is_resumed => self.apply(created, props).await,
            None => Ok(()),
        }
    }

    /// Asks the rules that could not be read when the record was written, and opens the record to
    /// the project when none of them makes it private: answers those that do. When they cannot be
    /// read the last time either, it stays private, and its feed says why.
    async fn ask_again(
        &self,
        is_last_try: bool,
        created: &mut PgRow,
    ) -> Result<PrivateBy, DbError> {
        let (_, rule_kind) = self.kinds;
        let record = (self.project_id, self.record_id);
        match plan_privacy_rules(self.pool, rule_kind, record, None, true).await {
            Ok(plan) => {
                let by = plan.map(|plan| plan.by).unwrap_or_default();
                if by.is_empty() {
                    self.open(created).await?;
                } else {
                    self.hide(created).await?;
                }
                Ok(by)
            }
            Err(error) if is_last_try => {
                tracing::error!(
                    project_id = %self.project_id,
                    record_id = %self.record_id,
                    %error,
                    "The privacy rules of a new record could not be read: it stays private"
                );
                let noun = self.noun();
                let said = format!(
                    "🔒 **Private:** OneUptime could not read the project's privacy rules when this {noun} was created, so it is visible only to its owners, Project Admins, and Project Owners. One of them can make it visible to the whole project."
                );
                let root = InteractionProps::root();
                feeds::write_feed_entry(self.ctx.service, self.entry(said, RED_500), &root).await;
                self.hide(created).await?;
                Ok(PrivateBy::default())
            }
            Err(error) => Err(DbError::Database(error.to_string())),
        }
    }

    /// Keeps off the status pages a record that stays private, as one that is created private is:
    /// making it public later does not show it on one. Somebody may have made it public since.
    async fn hide(&self, created: &mut PgRow) -> Result<(), DbError> {
        let (_, rule_kind) = self.kinds;
        let mut hidden = PgRow::new();
        hide_from_status_pages(rule_kind, &mut hidden);
        if hidden.is_empty() {
            return Ok(());
        }
        let private = object([
            ("_id", json!(self.record.id)),
            ("isPrivate", Value::Bool(true)),
        ]);
        let root = InteractionProps::root();
        let written = self
            .ctx
            .service
            .update_one_by(self.ctx.table, private, hidden.clone(), &root)
            .await?;
        if written > 0 {
            created.extend(hidden);
        }
        Ok(())
    }

    /// Opens to the project a record that was private only until the rules could be read. The
    /// workflows that listen for a new record, which start for no private one, start once the
    /// create's steps are done.
    async fn open(&self, created: &mut PgRow) -> Result<(), DbError> {
        let noun = self.noun();
        let said = format!(
            "🔓 **No longer private:** OneUptime could not read the project's privacy rules when this {noun} was created, so it was private until they were read. None of them applies to it."
        );
        // Opened by an earlier run of the create, it is as people have left it since.
        if self.is_resumed && self.has_told(&said).await? {
            return Ok(());
        }
        let service = self.ctx.service;
        let private = object([
            ("_id", json!(self.record.id)),
            ("isPrivate", Value::Bool(true)),
        ]);
        let public = object([("isPrivate", Value::Bool(false))]);
        let root = InteractionProps::root();
        service
            .update_one_by(self.ctx.table, private, public, &root)
            .await?;
        created.insert("isPrivate".to_string(), Value::Bool(false));
        feeds::write_feed_entry(service, self.entry(said, GREEN_500), &root).await;
        Ok(())
    }

    /// The entry of the record's feed that names the rules that made it private.
    async fn tell_applied(&self, by: &PrivateBy, props: &InteractionProps) -> Result<(), DbError> {
        let (_, rule_kind) = self.kinds;
        if by.is_empty() {
            return Ok(());
        }
        match privacy_rule_record(rule_kind, by) {
            Some((_, said)) => self.tell(said, props).await,
            None => Ok(()),
        }
    }

    /// Writes an entry of the record's feed once.
    async fn tell(&self, said: String, props: &InteractionProps) -> Result<(), DbError> {
        if self.is_resumed && self.has_told(&said).await? {
            return Ok(());
        }
        feeds::try_write_feed_entry(self.ctx.service, self.entry(said, RED_500), props).await
    }

    /// Applies the rules to a record that is written already.
    async fn apply(&self, created: &mut PgRow, props: &InteractionProps) -> Result<(), DbError> {
        let (_, rule_kind) = self.kinds;
        let applied = apply_privacy_rules(self.pool, rule_kind, self.project_id, self.record_id)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        let Some(said) = applied.feed_markdown else {
            return Ok(());
        };
        created.insert("isPrivate".to_string(), Value::Bool(true));
        if let Some(is_shown) = created.get_mut("isVisibleOnStatusPage") {
            *is_shown = Value::Bool(false);
        }
        if rule_kind == RuleRecordKind::Alert {
            // The data check that it is of does not give it away.
            refresh_checks_of_alerts(self.pool, &[self.record_id]).await;
        }
        self.tell(said, props).await
    }

    async fn has_told(&self, said: &str) -> Result<bool, DbError> {
        let (feed_kind, _) = self.kinds;
        has_feed_item(
            self.ctx.service,
            feed_kind.feed(),
            &self.record.id,
            PRIVACY_RULE_EXECUTED,
            None,
            |written| written == said,
        )
        .await
    }

    fn entry(&self, markdown: String, color: &str) -> feeds::FeedEntryWrite<'_> {
        feeds::FeedEntryWrite {
            kind: self.kinds.0,
            project_id: &self.record.project_id,
            record_id: &self.record.id,
            event_type: PRIVACY_RULE_EXECUTED,
            markdown,
            more_info: None,
            display_color: Some(color.to_string()),
        }
    }

    /// What its feed calls the record.
    const fn noun(&self) -> &'static str {
        match self.kinds.0 {
            FeedRecordKind::Incident => "incident",
            FeedRecordKind::Alert => "alert",
            FeedRecordKind::IncidentEpisode | FeedRecordKind::AlertEpisode => "episode",
            FeedRecordKind::ScheduledMaintenance => "event",
        }
    }
}

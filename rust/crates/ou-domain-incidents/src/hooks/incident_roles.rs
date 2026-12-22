//! The roles people hold on an incident (Node's `IncidentMemberService`, #14763).
//!
//! Only a member of the project holds one, and nobody the same one twice. Each change is an entry
//! in the incident's feed, in Node's words ([`super::role_feed_text`]), by whoever made it: a
//! role given or taken off, handed to another person in one write (Reassign, #10191: "Reassigned
//! **Responder** on … from … to …"), or its person moved to another role (#10274: "Moved … from …
//! to …"). One write that does both reads as the old holder taken off and the new one given the
//! role. A role handed on or changed is told to the person who holds it now, as a new one is
//! (`IncidentMember:SendMemberAddedEmail`); they are invited to the incident's channels whose
//! rules add the people given a role, and the channels' topic is set again. Each entry is posted
//! in the incident's channels, opening with whoever made the change; a role the incident was
//! declared with says nothing new where its Created card shows it already.
//!
//! What an entry cannot read is logged: the change it is about stands.

use super::role_feed_text::{workflow_of, MadeBy, RoleCause, RoleEntry};
use super::roles::{
    check_role_change, invite_holder, is_same_id, refresh_topic, RoleChange, RoleTable,
};
use super::{
    columns, find_rows, id_of, is_project_member, object, project_of, refuse, IncidentsHookDeps,
};
use async_trait::async_trait;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessagingRelay, WorkspaceRecord};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::card_facts;
use ou_model_hooks::feed::{user_markdown, GRAY_500, RED_500};
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// What a person who is no member of the project is told when given a role on one of its
/// incidents, or handed one (`NOT_A_PROJECT_MEMBER_ROLE_MESSAGE`).
pub const NOT_A_PROJECT_MEMBER_ROLE_MESSAGE: &str =
    "This user is not a member of this project and cannot be assigned a role on this incident.";
/// A Reassign that names nobody (`ROLE_HOLDER_REQUIRED_MESSAGE`).
pub const ROLE_HOLDER_REQUIRED_MESSAGE: &str =
    "An incident role is always held by someone. To take this person off the role, remove them from it instead.";
/// A Reassign of more than one row (`REASSIGN_ONE_ROLE_AT_A_TIME_MESSAGE`).
pub const REASSIGN_ONE_ROLE_AT_A_TIME_MESSAGE: &str = "Reassign one incident role at a time.";
/// A Reassign to someone who holds the role already (`ALREADY_HOLDS_INCIDENT_ROLE_MESSAGE`).
pub const ALREADY_HOLDS_INCIDENT_ROLE_MESSAGE: &str =
    "This person already holds this role on this incident. Choose someone else to hand it to.";
/// A move to no role (`ROLE_REQUIRED_MESSAGE`).
pub const ROLE_REQUIRED_MESSAGE: &str =
    "A person on an incident always holds a role. To take them off this one, remove them from it instead.";
/// A move of more than one row (`MOVE_ONE_ROLE_AT_A_TIME_MESSAGE`).
pub const MOVE_ONE_ROLE_AT_A_TIME_MESSAGE: &str =
    "Move one person to another incident role at a time.";
/// A move to a role the person holds already (`ALREADY_HOLDS_TARGET_ROLE_MESSAGE`).
pub const ALREADY_HOLDS_TARGET_ROLE_MESSAGE: &str =
    "This person already holds that role on this incident. To take them off the role they hold now, remove them from it instead.";

/// An incident's role rows.
const INCIDENT_ROLES: RoleTable = RoleTable {
    table: "IncidentMember",
    record_column: "incidentId",
    holder_required: ROLE_HOLDER_REQUIRED_MESSAGE,
    reassign_one_at_a_time: REASSIGN_ONE_ROLE_AT_A_TIME_MESSAGE,
    // The check every update makes of a person takes one whose invitation still waits.
    not_a_member: Some(NOT_A_PROJECT_MEMBER_ROLE_MESSAGE),
    already_holds: ALREADY_HOLDS_INCIDENT_ROLE_MESSAGE,
    role_required: ROLE_REQUIRED_MESSAGE,
    move_one_at_a_time: MOVE_ONE_ROLE_AT_A_TIME_MESSAGE,
    already_holds_target: ALREADY_HOLDS_TARGET_ROLE_MESSAGE,
};

/// What the feed calls a role it cannot read.
const ROLE_WITHOUT_A_NAME: &str = "Member";

/// Registers the hooks of `IncidentMember`.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register(
        INCIDENT_ROLES.table,
        Arc::new(IncidentRoleHooks {
            workspace_messaging: deps.workspace_messaging.clone(),
            dashboard_url: deps.dashboard_url.clone(),
            feeds: deps.feeds(),
        }),
    )
}

/// The hooks of `IncidentMember`.
#[derive(Debug)]
struct IncidentRoleHooks {
    workspace_messaging: WorkspaceMessagingRelay,
    dashboard_url: DashboardUrl,
    /// What writes the incident's feed and posts each entry in its channels.
    feeds: RecordFeeds,
}

/// The role rows a delete removes, read before it.
#[derive(Debug)]
struct RolesToRemove {
    rows: Vec<PgRow>,
}

/// The id `data` holds under `column`, refused as Node refuses a create without it.
fn required_id(data: &PgRow, column: &str) -> Result<String, DbError> {
    match data.get(column).and_then(read_id) {
        Some(id) => Ok(id),
        None => refuse(format!("{column} is required")),
    }
}

/// The incident, as its channels know it.
fn record_of(project_id: &str, incident_id: &str) -> WorkspaceRecord {
    WorkspaceRecord::new(project_id, WorkspaceEventType::Incident, incident_id)
}

/// The entries one change of an incident's roles writes: the incident they link to, and who made
/// the change.
struct Telling<'a> {
    ctx: HookContext<'a>,
    dashboard_url: &'a DashboardUrl,
    feeds: &'a RecordFeeds,
    project_id: &'a str,
    incident_id: &'a str,
    incident: MarkdownText,
    workflow: Option<String>,
    /// The change's props, its person being who the entries say made it.
    author: InteractionProps,
}

impl<'a> Telling<'a> {
    /// The entries of a change `props` made, by `made_by`: nobody, for what OneUptime does by
    /// itself.
    async fn of(
        ctx: HookContext<'a>,
        (dashboard_url, feeds): (&'a DashboardUrl, &'a RecordFeeds),
        project_id: &'a str,
        incident_id: &'a str,
        props: &InteractionProps,
        made_by: Option<String>,
    ) -> Result<Self, DbError> {
        let rows = find_rows(
            ctx,
            "Incident",
            object([("_id", json!(incident_id))]),
            columns(&["incidentNumber", "incidentNumberWithPrefix"]),
            None,
            1,
        )
        .await?;
        let Some(incident) = rows.first() else {
            return refuse("Incident not found.");
        };
        // `getIncidentMarkdown`: [Incident INC-18](...).
        let number = incident
            .get("incidentNumberWithPrefix")
            .and_then(Value::as_str)
            .filter(|label| !label.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                let number = incident.get("incidentNumber").and_then(Value::as_i64);
                format!("#{}", number.map(|n| n.to_string()).unwrap_or_default())
            });
        let link = dashboard_url.add_route(&format!("/{project_id}/incidents/{incident_id}"));
        let workflow = workflow_of(props);
        let mut author = props.clone();
        author.user_id = made_by.filter(|user_id| !user_id.is_empty());
        Ok(Self {
            ctx,
            dashboard_url,
            feeds,
            project_id,
            incident_id,
            incident: FeedMarkdown::template(
                &["[Incident ", "](", ")"],
                &[MarkdownArg::Text(&number), MarkdownArg::Text(&link)],
            ),
            workflow,
            author,
        })
    }

    /// A person, as a link to them; empty for one who is gone.
    async fn person(&self, user_id: &str) -> Result<MarkdownText, DbError> {
        user_markdown(
            self.ctx.service,
            self.dashboard_url,
            user_id,
            Some(self.project_id),
        )
        .await
    }

    /// `getRoleName`: the role's name, "Member" for one it cannot read.
    async fn role_name(&self, role_id: &str) -> Result<String, DbError> {
        if role_id.is_empty() {
            return Ok(ROLE_WITHOUT_A_NAME.to_string());
        }
        let rows = find_rows(
            self.ctx,
            "IncidentRole",
            object([("_id", json!(role_id))]),
            columns(&["name"]),
            None,
            1,
        )
        .await?;
        Ok(rows
            .first()
            .and_then(|role| role.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(ROLE_WITHOUT_A_NAME)
            .to_string())
    }

    fn entry<'b>(&'b self, role: &'b str) -> RoleEntry<'b> {
        RoleEntry {
            role,
            incident: &self.incident,
            workflow: self.workflow.as_deref(),
        }
    }

    /// Whether `user_id` made the change.
    fn is_by(&self, user_id: &str) -> bool {
        self.author
            .user_id
            .as_deref()
            .is_some_and(|author| is_same_id(author, user_id))
    }

    /// Writes an entry in the incident's feed and posts it in its channels, opening with whoever
    /// made the change (`leadWithAuthor`). `card_facts`: what the incident's Created card shows of
    /// it already, where the entry says nothing new while it waits for the card.
    async fn write(
        &self,
        markdown: MarkdownText,
        event_type: &'static str,
        color: &str,
        card_facts: Vec<String>,
    ) {
        let entry = RecordEntry::new(event_type, markdown.into_string())
            .color(color)
            .made_by(None, &self.author)
            .posted_with_author()
            .shown_on_card_as(card_facts);
        self.feeds
            .write(
                self.ctx.service,
                &record_of(self.project_id, self.incident_id),
                entry,
            )
            .await;
    }

    /// `user_id` given the role `role_id`, by OneUptime for `cause` when it has one. `is_declared`
    /// for a role the incident's Created card may show already: one given as the row was created
    /// (`WorkspaceCreatedCardFacts.role`).
    async fn given(
        &self,
        user_id: &str,
        role_id: &str,
        cause: Option<&RoleCause>,
        is_declared: bool,
    ) -> Result<(), DbError> {
        let role = self.role_name(role_id).await?;
        let person = self.person(user_id).await?;
        let entry = self.entry(&role).added(&person, self.is_by(user_id), cause);
        let card_facts = if is_declared && !role_id.is_empty() {
            vec![card_facts::role(role_id, user_id)]
        } else {
            Vec::new()
        };
        self.write(entry, "IncidentMemberAdded", GRAY_500, card_facts)
            .await;
        Ok(())
    }

    /// `user_id` taken off the role `role_id`; nothing is said of a person who is gone.
    async fn taken_off(&self, user_id: &str, role_id: &str) -> Result<(), DbError> {
        let person = self.person(user_id).await?;
        if person.is_empty() {
            return Ok(());
        }
        let role = self.role_name(role_id).await?;
        let entry = self.entry(&role).removed(&person, self.is_by(user_id));
        self.write(entry, "IncidentMemberRemoved", RED_500, Vec::new())
            .await;
        Ok(())
    }

    /// `tellOfRoleChange`: the role handed on or its person moved, in one entry; both at once, as
    /// the old holder taken off the old role and the new one given the new one.
    async fn changed(&self, change: &RoleChange) -> Result<(), DbError> {
        if change.is_handed_on() && change.is_moved() {
            self.taken_off(&change.from_user_id, &change.from_role_id)
                .await?;
            if !self.person(&change.to_user_id).await?.is_empty() {
                self.given(&change.to_user_id, &change.to_role_id, None, false)
                    .await?;
            }
            return Ok(());
        }
        let to = self.person(&change.to_user_id).await?;
        if to.is_empty() {
            return Ok(());
        }
        let role = self.role_name(&change.to_role_id).await?;
        let entry = if change.is_handed_on() {
            let from = self.person(&change.from_user_id).await?;
            let made_by = if self.is_by(&change.to_user_id) {
                MadeBy::To
            } else if self.is_by(&change.from_user_id) {
                MadeBy::From
            } else {
                MadeBy::Other
            };
            self.entry(&role).reassigned(&from, &to, made_by)
        } else {
            let from_role = self.role_name(&change.from_role_id).await?;
            self.entry(&role)
                .moved(&to, &from_role, self.is_by(&change.to_user_id))
        };
        self.write(entry, "IncidentMemberAdded", GRAY_500, Vec::new())
            .await;
        Ok(())
    }
}

/// Logs what an entry about an incident's roles could not read: the change stands.
fn log_unsaid(incident_id: &str, said: Result<(), DbError>) {
    if let Err(error) = said {
        tracing::error!(
            incident_id,
            error = %error,
            "a change of an incident's roles could not be said in its feed"
        );
    }
}

#[async_trait]
impl ModelHooks for IncidentRoleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let incident_id = required_id(data, "incidentId")?;
        let user_id = required_id(data, "userId")?;
        let role_id = required_id(data, "incidentRoleId")?;

        // Only a member of the project can hold a role on its incidents. The automatic
        // paths (commander auto-assignment, monitor criteria, episode roles) skip a person
        // who left before getting here; this is the backstop.
        if let Some(project_id) = project_of(data, create_by.props.tenant_id.as_deref()) {
            if !is_project_member(ctx, &project_id, &user_id).await? {
                return refuse(NOT_A_PROJECT_MEMBER_ROLE_MESSAGE);
            }
        }

        // Nobody holds one role on one incident twice.
        let existing = find_rows(
            ctx,
            INCIDENT_ROLES.table,
            object([
                ("incidentId", json!(incident_id)),
                ("userId", json!(user_id)),
                ("incidentRoleId", json!(role_id)),
            ]),
            columns(&["_id"]),
            None,
            1,
        )
        .await?;
        if !existing.is_empty() {
            return refuse("This user is already assigned to this role for this incident");
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = id_of(&created, "projectId");
        let incident_id = id_of(&created, "incidentId");
        let user_id = id_of(&created, "userId");
        if project_id.is_empty() || incident_id.is_empty() || user_id.is_empty() {
            return Ok(created);
        }
        let props = &on_create.create_by.props;
        // What OneUptime gave by itself has no author, and says why.
        let cause = RoleCause::read(&on_create.create_by.misc_data_props, props);
        let made_by = if cause.is_some() {
            None
        } else {
            Some(id_of(&created, "createdByUserId"))
                .filter(|user_id| !user_id.is_empty())
                .or_else(|| props.user_id.clone())
        };
        let said = async {
            Telling::of(
                ctx,
                (&self.dashboard_url, &self.feeds),
                &project_id,
                &incident_id,
                props,
                made_by,
            )
            .await?
            .given(
                &user_id,
                &id_of(&created, "incidentRoleId"),
                cause.as_ref(),
                true,
            )
            .await
        }
        .await;
        log_unsaid(&incident_id, said);
        let record = record_of(&project_id, &incident_id);
        invite_holder(&self.workspace_messaging, record.clone(), &user_id).await;
        refresh_topic(&self.workspace_messaging, record).await;
        Ok(created)
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if check_role_change(ctx, &INCIDENT_ROLES, update_by)
            .await?
            .is_some()
        {
            // Told of the role the row gives them now, as a new row's person is.
            update_by
                .data
                .insert("isMemberNotified".to_string(), json!(false));
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(change) = RoleChange::take_written(&mut on_update.update_by, updated_ids) else {
            return Ok(());
        };
        let props = &on_update.update_by.props;
        let said = async {
            Telling::of(
                ctx,
                (&self.dashboard_url, &self.feeds),
                &change.project_id,
                &change.record_id,
                props,
                props.user_id.clone(),
            )
            .await?
            .changed(&change)
            .await
        }
        .await;
        log_unsaid(&change.record_id, said);
        let record = record_of(&change.project_id, &change.record_id);
        invite_holder(
            &self.workspace_messaging,
            record.clone(),
            &change.to_user_id,
        )
        .await;
        refresh_topic(&self.workspace_messaging, record).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&["_id", "projectId", "incidentId", "userId", "incidentRoleId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RolesToRemove { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(removed) = on_delete.carry_forward.take::<RolesToRemove>() else {
            return Ok(());
        };
        let props = &on_delete.delete_by.props;
        let mut incidents = BTreeSet::new();
        for row in &removed.rows {
            let id = id_of(row, "_id");
            if !deleted_ids
                .iter()
                .any(|deleted| is_same_id(&deleted.to_string(), &id))
            {
                continue;
            }
            let project_id = id_of(row, "projectId");
            let incident_id = id_of(row, "incidentId");
            let user_id = id_of(row, "userId");
            if project_id.is_empty() || incident_id.is_empty() || user_id.is_empty() {
                continue;
            }
            let said = async {
                Telling::of(
                    ctx,
                    (&self.dashboard_url, &self.feeds),
                    &project_id,
                    &incident_id,
                    props,
                    props.user_id.clone(),
                )
                .await?
                .taken_off(&user_id, &id_of(row, "incidentRoleId"))
                .await
            }
            .await;
            log_unsaid(&incident_id, said);
            incidents.insert((project_id, incident_id));
        }
        for (project_id, incident_id) in incidents {
            refresh_topic(
                &self.workspace_messaging,
                record_of(&project_id, &incident_id),
            )
            .await;
        }
        Ok(())
    }
}

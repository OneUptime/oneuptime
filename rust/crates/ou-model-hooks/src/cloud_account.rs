//! The hooks of a cloud account (`CloudAccountService`): its timeline starts with how it came
//! to OneUptime, what OneUptime AI may do in it is held to the rules of every resource an AI
//! agent serves ([`crate::resource_ai_access`]) and told on its timeline, whoever lets AI read
//! its log lines is told there too, and a delete settles the AI fixes in flight on it and takes
//! its Cloud AI agent.
//!
//! An account is one of three kinds of resource, its cloud's: each has its own catalog of
//! changes, so one write changes what AI may do on the accounts of one cloud.
//!
//! The accounts a cloud connection finds are kept by its reads
//! (`ou_domain_core::cloud_costs`), which start their timelines themselves.

use crate::deps::DashboardUrl;
use crate::feed::{
    create_feed_item, find_by_id, labelled_markdown_link, record_markdown_link, text_of,
    user_markdown, FeedItem, FeedTable, BLUE_500, GRAY_500, YELLOW_500,
};
use crate::js;
use crate::resource_ai_access::settings::{AccessChange, Place, Teller};
use crate::resource_ai_access::{cleanup, fix_again, settings, AiResourceType};
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The switch that lets an investigation read an account's log lines.
pub const LOG_READS: &str = "isAiLogReadEnabled";

/// What a write that would change what AI may do on two clouds at once is told.
pub const ONE_CLOUD_AT_A_TIME: &str =
    "Change what OneUptime AI may do on the accounts of one cloud at a time.";

/// The kind of a timeline line that says an account was changed.
const ACCOUNT_UPDATED: &str = "CloudAccountUpdated";

/// The account's timeline.
pub(crate) const CLOUD_ACCOUNT_FEED: FeedTable = FeedTable {
    table: "CloudAccountFeed",
    record_column: "cloudAccountId",
    event_type_column: "cloudAccountFeedEventType",
};

/// An account of whichever cloud: they all have the same settings.
const ANY_CLOUD: Place = Place::Resource(AiResourceType::AwsAccount);

/// The hooks of `CloudAccount`.
#[derive(Debug, Clone)]
pub struct CloudAccountHooks {
    dashboard_url: DashboardUrl,
    /// Where what waited for an account's Fixes is queued.
    postgres: Option<PgPool>,
}

/// What an update found before it wrote: handed to its success hook.
#[derive(Debug, Default)]
struct AccountWrite {
    /// What AI could do on each account of its cloud, when the write sets it.
    access: Option<(Place, settings::AccessWrite)>,
    /// Each account's project and whether AI read its logs, when a person writes the switch.
    log_reads: Option<BTreeMap<String, (String, bool)>>,
}

/// The kind of resource an account `row` is, if its cloud is one AI agents serve.
fn kind_of(row: &PgRow) -> Option<AiResourceType> {
    text_of(row, "provider").and_then(AiResourceType::of_cloud)
}

impl CloudAccountHooks {
    /// The hooks, linking to the dashboard at `dashboard_url`; `postgres` is where a write that
    /// turns an account's Fixes on queues what waited for them.
    pub fn new(dashboard_url: DashboardUrl, postgres: Option<PgPool>) -> Self {
        Self {
            dashboard_url,
            postgres,
        }
    }

    /// "[AWS account prod](...)": its cloud's noun and its name, or its id without one
    /// (`getCloudAccountMarkdownLink`).
    async fn link(
        &self,
        service: &PgService,
        project_id: &str,
        account_id: &str,
    ) -> Result<MarkdownText, DbError> {
        let row = find_by_id(
            service,
            "CloudAccount",
            account_id,
            &["name", "accountId", "provider"],
        )
        .await?
        .unwrap_or_default();
        let noun = kind_of(&row).map_or("Cloud account", AiResourceType::display_name);
        let name = ["name", "accountId"]
            .into_iter()
            .filter_map(|column| text_of(&row, column))
            .map(js::trim)
            .find(|name| !name.is_empty());
        let link = self
            .dashboard_url
            .add_route(&format!("/{project_id}/cloud/accounts/{account_id}"));
        Ok(match name {
            Some(name) => record_markdown_link(noun, name, &link),
            None => labelled_markdown_link(noun, &link),
        })
    }

    /// How an account came to OneUptime: who added it, or the connection that found it.
    async fn created_line(
        &self,
        service: &PgService,
        created: &PgRow,
        project_id: &str,
        account_id: &str,
        user_id: Option<&str>,
    ) -> Result<MarkdownText, DbError> {
        let link = self.link(service, project_id, account_id).await?;
        if let Some(user_id) = user_id {
            let person =
                user_markdown(service, &self.dashboard_url, user_id, Some(project_id)).await?;
            let person = if person.is_empty() {
                FeedMarkdown::template(&["A user"], &[])
            } else {
                person
            };
            return Ok(FeedMarkdown::template(
                &["\u{2601}\u{FE0F} **", "** added ", "."],
                &[MarkdownArg::Markdown(&person), MarkdownArg::Markdown(&link)],
            ));
        }
        let Some(connection_id) = created.get("cloudConnectionId").and_then(relation_id::read)
        else {
            return Ok(FeedMarkdown::template(
                &["\u{2601}\u{FE0F} ", " was added."],
                &[MarkdownArg::Markdown(&link)],
            ));
        };
        let connection = find_by_id(service, "CloudConnection", &connection_id, &["name"]).await?;
        let name = connection
            .as_ref()
            .and_then(|connection| text_of(connection, "name"))
            .map(js::trim)
            .filter(|name| !name.is_empty());
        Ok(match name {
            Some(name) => FeedMarkdown::template(
                &[
                    "\u{2601}\u{FE0F} OneUptime found ",
                    " when the cloud connection **",
                    "** first read it.",
                ],
                &[MarkdownArg::Markdown(&link), MarkdownArg::Text(name)],
            ),
            None => FeedMarkdown::template(
                &[
                    "\u{2601}\u{FE0F} OneUptime found ",
                    " when a cloud connection first read it.",
                ],
                &[MarkdownArg::Markdown(&link)],
            ),
        })
    }

    /// Who a person's write of `on_update` was, as a line of the account's timeline names them.
    fn teller<'a>(
        &'a self,
        service: &'a PgService,
        on_update: &'a OnUpdate,
        project_id: &'a str,
    ) -> Teller<'a> {
        Teller {
            service,
            dashboard_url: &self.dashboard_url,
            user_id: on_update.update_by.props.user_id.as_deref(),
            project_id,
        }
    }

    /// Tells an account's timeline what a person's write changed of its AI access.
    async fn tell_access_change(
        &self,
        service: &PgService,
        on_update: &OnUpdate,
        (place, before): (Place, &settings::Settings),
        account_id: &str,
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let changes = settings::describe_changes(place, data, before);
        let (Some(project_id), false) = (before.project_id.as_deref(), changes.is_empty()) else {
            return Ok(());
        };
        let link = self.link(service, project_id, account_id).await?;
        let teller = self.teller(service, on_update, project_id);
        let change = settings::access_change(place, teller, data, before, &changes, &link).await?;
        let item = change.into_feed_item(teller, account_id, ACCOUNT_UPDATED.to_string());
        create_feed_item(service, CLOUD_ACCOUNT_FEED, item).await;
        Ok(())
    }

    /// Tells an account's timeline who let AI read its log lines, or stopped it: they can hold
    /// customer data, so the switch never turns unrecorded (`writeLogReadsFeed`).
    async fn tell_log_reads(
        &self,
        teller: Teller<'_>,
        account_id: &str,
        is_on: bool,
    ) -> Result<(), DbError> {
        let (actor, _) = settings::changed_by(teller).await?;
        let link = self
            .link(teller.service, teller.project_id, account_id)
            .await?;
        let told = FeedMarkdown::template(
            &[
                "\u{1F916} ",
                " changed what OneUptime AI may do on ",
                ":\n\n- Reading the account's log lines during investigations turned **",
                "**",
            ],
            &[
                MarkdownArg::Markdown(&actor),
                MarkdownArg::Markdown(&link),
                MarkdownArg::Text(if is_on { "on" } else { "off" }),
            ],
        );
        let more = if is_on {
            "Investigations may now read this account's recent log lines (CloudWatch Logs, Log Analytics or Cloud Logging) through its read-only connection. Log lines can hold customer data."
        } else {
            "Investigations no longer read this account's log lines."
        };
        let change = AccessChange {
            told: told.into_string(),
            more: more.to_string(),
            color: if is_on { YELLOW_500 } else { GRAY_500 },
        };
        let item = change.into_feed_item(teller, account_id, ACCOUNT_UPDATED.to_string());
        create_feed_item(teller.service, CLOUD_ACCOUNT_FEED, item).await;
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for CloudAccountHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root && create_by.data.contains_key("aiAgentKeys") {
            return Err(DbError::NotAuthorized(
                "aiAgentKeys is managed by OneUptime and cannot be written directly.".to_string(),
            ));
        }
        if let Some(kind) = kind_of(&create_by.data) {
            settings::check_create(Place::Resource(kind), &mut create_by)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let id_of = |column: &str| created.get(column).and_then(relation_id::read);
        let (Some(project_id), Some(account_id)) = (id_of("projectId"), id_of("_id")) else {
            return Ok(created);
        };
        let user_id = id_of("createdByUserId")
            .or_else(|| on_create.create_by.props.user_id.clone())
            .filter(|user_id| !user_id.is_empty());
        let line = self
            .created_line(
                ctx.service,
                &created,
                &project_id,
                &account_id,
                user_id.as_deref(),
            )
            .await;
        match line {
            Ok(line) => {
                let item = FeedItem {
                    record_id: account_id,
                    project_id,
                    event_type: "CloudAccountCreated".to_string(),
                    feed_info_in_markdown: line.into_string(),
                    display_color: Some(BLUE_500.to_string()),
                    user_id,
                    ..FeedItem::default()
                };
                create_feed_item(ctx.service, CLOUD_ACCOUNT_FEED, item).await;
            }
            // The account is created: its timeline starts without the line.
            Err(error) => tracing::error!(
                "Could not record how cloud account {account_id} was added: {error}"
            ),
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root && update_by.data.contains_key("aiAgentKeys") {
            return Err(DbError::NotAuthorized(
                "aiAgentKeys is managed by OneUptime and cannot be written directly.".to_string(),
            ));
        }
        let data = &update_by.data;
        if !settings::writes_ai_access(ANY_CLOUD, data) && !data.contains_key(LOG_READS) {
            return Ok(OnUpdate::new(update_by));
        }
        settings::refuse_server_only(&update_by.data, &update_by.props)?;
        let select: Map<String, Value> = ["_id", "projectId", "provider", LOG_READS]
            .into_iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let kinds: BTreeSet<&str> = rows
            .iter()
            .filter_map(kind_of)
            .map(AiResourceType::name)
            .collect();
        if kinds.len() > 1 {
            return Err(DbError::BadData(ONE_CLOUD_AT_A_TIME.to_string()));
        }
        let access = match rows.iter().find_map(kind_of).map(Place::Resource) {
            Some(place) => settings::check_update(ctx, place, &mut update_by)
                .await?
                .map(|write| (place, write)),
            None => None,
        };
        let is_a_person_s_switch = !update_by.props.is_root
            && update_by.data.get(LOG_READS).is_some_and(Value::is_boolean);
        let log_reads = is_a_person_s_switch.then(|| {
            rows.iter()
                .filter_map(|row| {
                    let id = row.get("_id").and_then(relation_id::read)?;
                    let project_id = row.get("projectId").and_then(relation_id::read)?;
                    let was_on = row.get(LOG_READS) == Some(&Value::Bool(true));
                    Some((id.to_ascii_lowercase(), (project_id, was_on)))
                })
                .collect()
        });
        Ok(if access.is_none() && log_reads.is_none() {
            OnUpdate::new(update_by)
        } else {
            OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(AccountWrite { access, log_reads }),
            )
        })
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        fix_again::after_settings_were_written(
            self.postgres.as_ref(),
            ANY_CLOUD,
            &on_update.update_by.data,
            updated_ids,
        )
        .await;
        let Some(write) = on_update.carry_forward.get::<AccountWrite>() else {
            return Ok(());
        };
        // The write stands: what it changed is told as far as it can be.
        if let Some((place, access)) = &write.access {
            for id in updated_ids {
                let id = id.to_string();
                let Some(before) = access.before.get(&id) else {
                    continue;
                };
                let told = self
                    .tell_access_change(ctx.service, on_update, (*place, before), &id)
                    .await;
                if let Err(error) = told {
                    tracing::error!(
                        "Could not record who changed what OneUptime AI may do on cloud account {id}: {error}"
                    );
                }
            }
            settings::mark_configured(ctx, access, updated_ids).await?;
        }
        if let Some(log_reads) = &write.log_reads {
            let is_on = on_update.update_by.data.get(LOG_READS) == Some(&Value::Bool(true));
            for id in updated_ids {
                let id = id.to_string();
                let Some((project_id, _)) =
                    log_reads.get(&id).filter(|(_, was_on)| *was_on != is_on)
                else {
                    continue;
                };
                let teller = self.teller(ctx.service, on_update, project_id);
                let told = self.tell_log_reads(teller, &id, is_on).await;
                if let Err(error) = told {
                    tracing::error!(
                        "Could not record the log read switch of cloud account {id}: {error}"
                    );
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let deleted =
            cleanup::before_delete(ctx, cleanup::Deleted::CloudAccounts, &mut delete_by).await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(deleted),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(deleted) = on_delete.carry_forward.get::<cleanup::DeletedResources>() {
            cleanup::after_delete(
                ctx.service,
                deleted,
                deleted_ids,
                &on_delete.delete_by.props,
            )
            .await;
        }
        Ok(())
    }
}

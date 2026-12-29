//! The hooks of user overrides (`OnCallDutyPolicyUserOverride`, Node's
//! `OnCallDutyPolicyUserOverrideService`): while somebody is away, an override sends the pages
//! that would reach them to the person who covers - or, with nobody named, skips them in their
//! schedules' rotations - for a set time: on one on-call schedule, whichever policies use it, on
//! one policy, or (global) on every policy.
//!
//! An add, an edit and a delete through the records' service are held to what Node held them
//! to:
//!
//! - an override has a person who is away, a start and an end in that order, and a cover who
//!   is not the person away, and is on a schedule or on a policy, never on both;
//! - a global override takes a grant over the whole project (`GlobalUserOverrideAccess`);
//! - Manage On-Call Policy User Overrides for Own Team reaches the people of the teams that
//!   give it only, unless another grant reaches everyone (`UserOverrideTeamAccess`, #9733);
//! - one person's overrides in one scope - a schedule, a policy, or global - may not overlap
//!   (`UserOverrideOverlap`, #7630): adds, and edits that move a time, are decided one after
//!   another in a project, so two that overlap cannot both be saved;
//! - an override that has ended stays as it was, a start that has passed stays, and no time
//!   is moved to the past (`UserOverrideEdit`, #7631); a time sent back as it is stays as it
//!   was saved.
//!
//! Each add, edit and delete is told in the policy's feed and channels - of one on a schedule, in
//! those of every policy that pages through the schedule, which name it. The rosters of the
//! schedules the person away is in are then worked out again at once, and whoever comes on
//! call, or is no longer, is told as at a hand-off ([`ScheduleChangeTellerRelay`]). Whoever saves
//! waits for no provider: neither for the chats nor for the people's emails.

use super::lifecycle::TimelineStateLock;
use super::records::or_logged;
use super::{
    columns, id_of, invalidate_on_duty_policies_projects, moment_of, refuse, table,
    IncidentsHookDeps,
};
use crate::node_dates::{dates_in_timezones, prefers_twelve_hour};
use crate::pg::PgOnCallStore;
use crate::policy_runs::chat_people::PolicyLine;
use crate::policy_runs::chat_text::{self, MomentText, OverrideLine};
use crate::policy_runs::schedule_handoff::{read_policies_through, ServerUrl};
use crate::policy_runs::schedule_roster::{OverriddenPeople, ScheduleChangeTellerRelay};
use crate::state::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::rbac::{HeldPermissions, RbacEngine};
use ou_db_pg::relation_id::{read as read_id, read_consistent};
use ou_db_pg::workspace_messaging::WorkspaceUpdateKind;
use ou_db_pg::{
    CarryForward, CreateBy, DatabaseRequestType, DbError, DeleteBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService,
    UpdateBy, UserPermission,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{
    create_feed_item, text_markdown, user_markdown, FeedItem, FEED_NOBODY_NAMED, GRAY_500,
    ON_CALL_DUTY_POLICY_FEED,
};
use ou_model_hooks::DashboardUrl;
use ou_workers::notices_on_their_way;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

mod access;
mod edit_validation;
mod overlap;
mod scope;
#[cfg(test)]
mod tests;

pub(crate) use access::{add_access, end_override_now};
use access::{
    check_global_override_access, check_team_access, people_of_write, OverridePeople, Reach, Write,
};
use edit_validation::feed_sentence;
pub(super) use overlap::name_in_project;
use overlap::{
    adds_time, edit_refusal, is_same_minute, refuse_overlap, schedules_overridden,
    still_covering_after_removal, OverrideTimes, TimesChange,
};
use scope::{is_any_global, scope_of_write, Scope};
/// Manage On-Call Policy User Overrides for Own Team (`USER_OVERRIDE_TEAM_PERMISSION`).
pub const USER_OVERRIDE_TEAM_PERMISSION: &str = "ManageTeamOnCallDutyPolicyUserOverride";

/// Adding an override for somebody outside the teams (`USER_OVERRIDE_TEAM_AWAY_REFUSAL`).
pub const USER_OVERRIDE_TEAM_AWAY_REFUSAL: &str = "The person who is away is not in a team that lets you manage their user overrides. Pick someone from your team.";
/// Adding or editing an override so that somebody outside the teams covers.
pub const USER_OVERRIDE_TEAM_COVER_REFUSAL: &str = "The person who covers is not in a team that lets you manage their user overrides. Pick someone from your team, or leave it to the next person in the rotation.";
/// Editing an override that names somebody outside the teams.
pub const USER_OVERRIDE_TEAM_EDIT_REFUSAL: &str = "This user override names someone who is not in a team that lets you manage their user overrides, so you can't change it. Ask someone who can manage every user override.";
/// Deleting one.
pub const USER_OVERRIDE_TEAM_DELETE_REFUSAL: &str = "This user override names someone who is not in a team that lets you manage their user overrides, so you can't delete it. Ask someone who can manage every user override.";
/// Holding the team permission through no team: an API key, a workflow.
pub const USER_OVERRIDE_TEAM_NO_TEAM_REFUSAL: &str = "Your permission to manage user overrides covers only the people in the teams it is given to, and no team gives it to you. An API key is in no team: give it Create, Edit and Delete On-Call Policy User Override instead.";

/// A global override added by a grant narrower than the project (`GLOBAL_USER_OVERRIDE_ADD_REFUSAL`).
pub const GLOBAL_USER_OVERRIDE_ADD_REFUSAL: &str = "A global user override applies to every on-call policy in the project, and your permission to add user overrides covers only some of them. Add the override on the on-call schedule's Overrides page, or on the policy's User Overrides page, instead.";
/// Deleted by one.
pub const GLOBAL_USER_OVERRIDE_DELETE_REFUSAL: &str = "A global user override applies to every on-call policy in the project, and your permission to delete user overrides covers only some of them. Someone whose permission covers every policy can delete it.";
/// Edited by one.
pub const GLOBAL_USER_OVERRIDE_EDIT_REFUSAL: &str = "A global user override applies to every on-call policy in the project, and your permission to edit user overrides covers only some of them. Someone whose permission covers every policy can edit it.";

/// An override that has ended is not changed (`USER_OVERRIDE_ENDED_REFUSAL`).
pub const USER_OVERRIDE_ENDED_REFUSAL: &str =
    "This override has already ended, so it can't be changed. Add a new override instead.";
/// Nor is the start of one that has started.
pub const USER_OVERRIDE_STARTED_REFUSAL: &str = "This override has already started, so when it starts can't be changed. You can still change when it ends, or who covers.";
/// Nor is a start moved to the past.
pub const USER_OVERRIDE_START_IN_PAST_REFUSAL: &str =
    "An override can't be moved to start in the past. Pick a start from now on.";
/// Nor an end.
pub const USER_OVERRIDE_END_IN_PAST_REFUSAL: &str =
    "An override can't be moved to end in the past. To end it now, pick the current time.";
/// What to do about an overlap (`USER_OVERRIDE_CONFLICT_WHAT_TO_DO`).
pub const USER_OVERRIDE_CONFLICT_WHAT_TO_DO: &str = "Change the times, or edit that override.";

/// An override the caller may not read, or that is gone, has no end to change.
pub(crate) const USER_OVERRIDE_NOT_FOUND_MESSAGE: &str =
    "This user override was not found. It may have been deleted: read the overrides again.";

/// An override the caller may read and not change is not theirs to end.
pub(crate) const END_OVERRIDE_REFUSAL: &str = "You do not have permission to end this override.";

const TIMES_REQUIRED: &str = "Start time and end time are required";
const START_BEFORE_END: &str = "Start time must be before end time";
const AWAY_REQUIRED: &str = "Override user is required";
const AWAY_IS_COVER: &str = "Override user and route alerts to user cannot be the same";
const TIME_TAKEN_AWAY: &str = "An override always has a start time and an end time, so neither can be removed. Pick another time instead.";
const END_AFTER_START: &str =
    "An override has to end after it starts. Pick an end time later than its start time.";
const COVERS_THEMSELVES: &str = "The person who is away cannot cover for themselves. Pick someone else to cover, or nobody, to skip them in the rotation.";

/// What an override being added is asked about under (`NEW_OVERRIDE_KEY`).
const NEW_OVERRIDE_KEY: &str = "new";

/// How many of the same person's overrides in the way the overlap check reads.
const OVERLAP_CONFLICTS_READ: i64 = 50;

/// Under what End Now tells the checks of its edit when it was pressed: a minute that turns
/// meanwhile puts the end it set in the past.
const END_NOW_PRESSED_AT: &str = "__ou_end_now_pressed_at";

/// Registers the hooks of user overrides.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register(
        "OnCallDutyPolicyUserOverride",
        Arc::new(UserOverrideHooks {
            pool: deps.postgres.clone(),
            cache: deps.cache.clone(),
            dashboard_url: deps.dashboard_url.clone(),
            encryption_secret: deps.encryption_secret.clone(),
            previous_encryption_secret: deps.previous_encryption_secret.clone(),
            teller: deps.schedule_change_teller.clone(),
        }),
    )
}

/// What the hooks of user overrides read and write with.
struct UserOverrideHooks {
    pool: Option<PgPool>,
    cache: Option<Arc<dyn CacheBackend>>,
    dashboard_url: DashboardUrl,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    teller: ScheduleChangeTellerRelay,
}

impl std::fmt::Debug for UserOverrideHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserOverrideHooks")
            .field("has_pool", &self.pool.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

/// An override as a write left it or found it, before the write (`OverrideBeforeEdit`).
#[derive(Debug, Clone)]
struct OverrideBefore {
    id: Uuid,
    project_id: String,
    scope: Scope,
    away_user_id: String,
    cover_user_id: Option<String>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

/// What `on_before_update` and `on_before_delete` hand on: the overrides as they were, and the
/// locks their times were decided under, held until they are saved.
#[derive(Debug, Default)]
struct OverridesBefore {
    rows: Vec<OverrideBefore>,
    times: TimesHeld,
}

/// The locks the writes of override times take in their projects (Node's `ProjectLimitLock`,
/// `USER_OVERRIDE_TIMES_LIMIT_NAME`): while one is held, no other add, and no edit that moves
/// a time, is decided there.
#[derive(Debug, Default)]
struct TimesHeld(Vec<TimelineStateLock>);

impl TimesHeld {
    /// Takes the lock of each of `projects`, always in one order.
    async fn take(projects: impl IntoIterator<Item = String>) -> Self {
        let projects: BTreeSet<String> = projects
            .into_iter()
            .map(|project| project.to_lowercase())
            .collect();
        let mut held = Vec::with_capacity(projects.len());
        for project in projects {
            held.push(TimelineStateLock::acquire(OVERRIDE_TIMES_LOCK, &project).await);
        }
        Self(held)
    }

    /// Lets go of them, once what they decided is saved.
    async fn release(self) {
        for lock in self.0 {
            lock.release().await;
        }
    }
}

/// What the lock on a project's override times is held under.
const OVERRIDE_TIMES_LOCK: &str = "OnCallDutyPolicyUserOverride.times";

impl OverrideBefore {
    /// The person away and the one who covers, if anybody does.
    fn people(&self) -> Vec<&str> {
        std::iter::once(self.away_user_id.as_str())
            .chain(self.cover_user_id.as_deref())
            .collect()
    }
}

/// A row of the table, as a write read it.
fn before_of(row: &PgRow) -> Option<OverrideBefore> {
    let text = |column: &str| {
        row.get(column)
            .and_then(read_id)
            .map(|id| id.to_lowercase())
    };
    Some(OverrideBefore {
        id: Uuid::parse_str(&id_of(row, "_id")).ok()?,
        project_id: text("projectId")?,
        scope: Scope::of_row(row),
        away_user_id: text("overrideUserId")?,
        cover_user_id: text("routeAlertsToUserId"),
        starts_at: row.get("startsAt").and_then(moment_of)?,
        ends_at: row.get("endsAt").and_then(moment_of)?,
    })
}

/// The columns an edit and a delete read of each override.
const BEFORE_COLUMNS: [&str; 8] = [
    "_id",
    "projectId",
    "onCallDutyPolicyScheduleId",
    "onCallDutyPolicyId",
    "overrideUserId",
    "routeAlertsToUserId",
    "startsAt",
    "endsAt",
];

impl UserOverrideHooks {
    /// Works out again at once who is on call in the schedules of everybody `overrides` cover,
    /// and tells whoever it changes, then has the reminders look again at all of them
    /// (`refreshRostersForOverrideUser`, `propagateShiftChangeForOverrides`). Without a teller,
    /// the schedules' next hand-off tells it.
    async fn tell_who_is_on_call<'a>(&self, overrides: impl Iterator<Item = &'a OverrideBefore>) {
        let (Some(teller), Some(pool)) = (self.teller.get(), &self.pool) else {
            return;
        };
        let id = |text: &str| Uuid::parse_str(text).ok();
        let mut by_project: BTreeMap<Uuid, OverriddenPeople> = BTreeMap::new();
        for entry in overrides {
            let (Some(project), Some(away)) = (id(&entry.project_id), id(&entry.away_user_id))
            else {
                continue;
            };
            let people = by_project.entry(project).or_default();
            if !people.overridden.contains(&away) {
                people.overridden.push(away);
            }
            if let Some(cover) = entry.cover_user_id.as_deref().and_then(id) {
                if !people.covers.contains(&cover) {
                    people.covers.push(cover);
                }
            }
        }
        let milestones = ou_db_pg::server_service()
            .and_then(|service| service.milestones())
            .unwrap_or_else(|| {
                Arc::new(ou_db_pg::milestones::ProjectMilestones::new(
                    pool.clone(),
                    ou_db_pg::AccessChangeRelay::new(),
                    None,
                ))
            });
        let store = PgOnCallStore::for_server(
            pool.clone(),
            self.encryption_secret.clone(),
            self.previous_encryption_secret.clone(),
            milestones,
        );
        let server = ServerUrl::from(&self.dashboard_url);
        for (project, people) in &by_project {
            teller
                .tell_overrides(&store, &server, *project, people, Utc::now())
                .await;
        }
    }

    /// Who hears of `entry`: its policy, or every policy in service that pages through its
    /// schedule. Nobody of a global one, which is on no policy of its own.
    async fn told_of(&self, entry: &OverrideBefore) -> Vec<ToldPolicy> {
        let project_id = entry.project_id.as_str();
        match &entry.scope {
            Scope::Global => Vec::new(),
            Scope::Policy(policy_id) => {
                let (name, link) = self.policy_of(project_id, policy_id).await;
                let overridden_schedules = match &self.pool {
                    Some(pool) => or_logged(
                        schedules_overridden(pool, entry, policy_id).await,
                        Vec::new(),
                        "The overrides on a policy's schedules could not be read, so its feed names none",
                    ),
                    None => Vec::new(),
                };
                vec![ToldPolicy {
                    policy_id: policy_id.clone(),
                    name,
                    link,
                    schedule: None,
                    overridden_schedules,
                }]
            }
            Scope::Schedule(schedule_id) => {
                let (Some(pool), Ok(id)) = (&self.pool, Uuid::parse_str(schedule_id)) else {
                    return Vec::new();
                };
                let policies = or_logged(
                    read_policies_through(pool, id).await,
                    Vec::new(),
                    "The policies that page through a schedule could not be read, so none is told of its override",
                );
                let schedule = self.schedule_of(project_id, schedule_id).await;
                policies
                    .into_iter()
                    .map(|(policy_id, name)| ToldPolicy {
                        link: self.policy_link(project_id, &policy_id.to_string()),
                        policy_id: policy_id.to_string(),
                        name,
                        schedule: Some(schedule.clone()),
                        overridden_schedules: Vec::new(),
                    })
                    .collect()
            }
        }
    }

    /// Posts an override's line to the channels of `told`, a policy that hears of it, opened by
    /// `author`: `say` is handed the line as each workspace names its people. The write waits for
    /// no workspace.
    async fn post_line(
        &self,
        entry: &OverrideBefore,
        told: &ToldPolicy,
        author: Option<&str>,
        say: impl Fn(&OverrideLine<'_>, MomentText<'_>) -> MarkdownText + Send + Sync + 'static,
    ) {
        let (Some(teller), Some(pool)) = (self.teller.get(), &self.pool) else {
            return;
        };
        let id = |text: &str| Uuid::parse_str(text).ok();
        let (Some(project_id), Some(policy_id), Some(away)) = (
            id(&entry.project_id),
            id(&told.policy_id),
            id(&entry.away_user_id),
        ) else {
            return;
        };
        let people: Vec<Uuid> = std::iter::once(away)
            .chain(entry.cover_user_id.as_deref().and_then(id))
            .collect();
        let schedule = told.schedule.as_ref().map(|(name, _)| name.as_str());
        let policy = chat_text::policy(&told.name, &told.link, schedule);
        let cover_not_joined = match &entry.cover_user_id {
            Some(cover) => self.cover_not_joined(&entry.project_id, cover).await,
            None => None,
        };
        let (channels, pool, now) = (teller.channels().clone(), pool.clone(), Utc::now());
        let (author, from, until) = (author.and_then(id), entry.starts_at, entry.ends_at);
        let told = told.clone();
        notices_on_their_way::start_in_turn(policy_id, async move {
            let line = PolicyLine {
                project_id,
                policy_id,
                kind: WorkspaceUpdateKind::Overrides,
                people: &people,
                author,
            };
            channels
                .post_line(&pool, line, now, |names, moment| {
                    let Some(person) = names.first() else {
                        return MarkdownText::default();
                    };
                    let line = OverrideLine {
                        policy: &policy,
                        person,
                        cover: names.get(1),
                        cover_not_joined,
                        from,
                        until,
                    };
                    told.and_what_comes_first(say(&line, moment))
                })
                .await;
        });
    }

    /// A person, as the policy's feed names them.
    async fn person(&self, service: &PgService, user_id: &str, project_id: &str) -> MarkdownText {
        user_markdown(service, &self.dashboard_url, user_id, Some(project_id))
            .await
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| text_markdown(FEED_NOBODY_NAMED))
    }

    /// The policy's name and its page in the Dashboard.
    async fn policy_of(&self, project_id: &str, policy_id: &str) -> (String, String) {
        let name: Option<String> = match (&self.pool, Uuid::parse_str(policy_id)) {
            (Some(pool), Ok(id)) => {
                sqlx::query_scalar(r#"SELECT "name" FROM "OnCallDutyPolicy" WHERE "_id" = $1"#)
                    .bind(id)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        let link = self.policy_link(project_id, policy_id);
        (name.unwrap_or_default(), link)
    }

    /// A policy's page in the Dashboard.
    fn policy_link(&self, project_id: &str, policy_id: &str) -> String {
        self.dashboard_url
            .add_route(&format!("/{project_id}/on-call-duty/policies/{policy_id}"))
    }

    /// The schedule's name and its page in the Dashboard.
    async fn schedule_of(&self, project_id: &str, schedule_id: &str) -> (String, String) {
        let name: Option<String> = match (&self.pool, Uuid::parse_str(schedule_id)) {
            (Some(pool), Ok(id)) => sqlx::query_scalar(
                r#"SELECT "name" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten(),
            _ => None,
        };
        let link = self.dashboard_url.add_route(&format!(
            "/{project_id}/on-call-duty/schedules/{schedule_id}"
        ));
        (name.unwrap_or_default(), link)
    }

    /// The time zones of `user_ids`, as the policy's feed writes a moment in them.
    async fn timezones_of(&self, user_ids: &[&str]) -> Vec<String> {
        let Some(pool) = &self.pool else {
            return Vec::new();
        };
        let mut zones = Vec::new();
        for user in user_ids {
            let Ok(id) = Uuid::parse_str(user) else {
                continue;
            };
            let zone: Option<Option<String>> =
                sqlx::query_scalar(r#"SELECT "timezone" FROM "User" WHERE "_id" = $1"#)
                    .bind(id)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten();
            if let Some(zone) = zone.flatten().filter(|zone| !zone.trim().is_empty()) {
                zones.push(zone);
            }
        }
        zones
    }

    /// `at` in each of `zones`, one line each (`getDateAsFormattedStringInMultipleTimezones`).
    fn in_zones(at: DateTime<Utc>, zones: &[String]) -> String {
        let zones: Vec<&str> = zones.iter().map(String::as_str).collect();
        dates_in_timezones(at, &zones, true).join("\n")
    }

    /// Whether `user_id` has only been invited to the project: the cover is paged by nothing
    /// until they join, and whether the invitation names them (`getCoverNotJoined`).
    async fn cover_not_joined(&self, project_id: &str, user_id: &str) -> Option<bool> {
        let pool = self.pool.as_ref()?;
        let (project, user) = (
            Uuid::parse_str(project_id).ok()?,
            Uuid::parse_str(user_id).ok()?,
        );
        let (members, invited_name): (i64, Option<String>) = sqlx::query_as(
            r#"SELECT (SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
                       AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL),
                   (SELECT "inviteeName" FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
                       AND COALESCE("hasAcceptedInvitation", false) = false AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC LIMIT 1)"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(pool)
        .await
        .ok()?;
        let pending: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
                   AND COALESCE("hasAcceptedInvitation", false) = false AND "deletedAt" IS NULL)"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(pool)
        .await
        .ok()?;
        (members == 0 && pending).then(|| {
            invited_name
                .map(|name| ou_model_hooks::feed::display_name(Some(&name)))
                .is_some_and(|name| !name.is_empty())
        })
    }

    /// What an override in `scope` does from when to when, as a policy's feed says it: whom the
    /// pages go to, or - with nobody named to cover - what becomes of the person's turns. One on a
    /// schedule is about their shifts there alone, and says so.
    async fn what_it_does(
        &self,
        entry: &OverrideBefore,
        away: &MarkdownText,
        cover: Option<(&str, &MarkdownText)>,
        (from, until): (&str, &str),
        spaced: bool,
    ) -> MarkdownText {
        let project_id = entry.project_id.as_str();
        let is_on_schedule = matches!(entry.scope, Scope::Schedule(_));
        let Some((cover_id, cover)) = cover else {
            if is_on_schedule {
                return md(
                    &[
                        "Nobody is named to cover, so from **",
                        "** to **",
                        "** each of their turns on this schedule goes to the next person in the rotation. No other schedule changes.",
                    ],
                    &[t(from), t(until)],
                );
            }
            return md(
                &[
                    "Nobody is named to cover, so from **",
                    "** to **",
                    "** each of their turns goes to the next person in the rotation, and they are not paged.",
                ],
                &[t(from), t(until)],
            );
        };
        let not_joined = match self.cover_not_joined(project_id, cover_id).await {
            Some(true) => md(
                &[
                    "**",
                    "** hasn't joined the project yet, so nobody is paged in place of **",
                    "** until they do.",
                ],
                &[m(cover), m(away)],
            ),
            Some(false) => md(
                &[
                    "Nobody is paged in place of **",
                    "** until they join the project.",
                ],
                &[m(away)],
            ),
            None => MarkdownText::default(),
        };
        if is_on_schedule {
            let goes_to = md(
                &[
                    "Their shifts on this schedule go to **",
                    "** from **",
                    "** to **",
                    "**. No other schedule changes.",
                ],
                &[m(cover), t(from), t(until)],
            );
            return if not_joined.is_empty() {
                goes_to
            } else {
                md(&["", " ", ""], &[m(&goes_to), m(&not_joined)])
            };
        }
        if spaced {
            // The add's words: two spaces before "to", and the sentence on after a space.
            md(
                &[
                    "All alerts will be routed to **",
                    "** from **",
                    "**  to **",
                    "**. ",
                    "",
                ],
                &[m(cover), t(from), t(until), m(&not_joined)],
            )
        } else if not_joined.is_empty() {
            md(
                &[
                    "All alerts will be routed to **",
                    "** from **",
                    "** to **",
                    "**.",
                ],
                &[m(cover), t(from), t(until)],
            )
        } else {
            md(
                &[
                    "All alerts will be routed to **",
                    "** from **",
                    "** to **",
                    "**. ",
                    "",
                ],
                &[m(cover), t(from), t(until), m(&not_joined)],
            )
        }
    }

    /// One entry in the policy's feed, from `user_id` when one made the change.
    async fn write_feed(
        &self,
        service: &PgService,
        (project_id, policy_id): (&str, &str),
        event_type: &str,
        markdown: MarkdownText,
        user_id: Option<&str>,
    ) {
        let item = FeedItem {
            record_id: policy_id.to_string(),
            project_id: project_id.to_string(),
            event_type: event_type.to_string(),
            feed_info_in_markdown: markdown.into_string(),
            more_information_in_markdown: None,
            display_color: Some(GRAY_500.to_string()),
            user_id: user_id.map(str::to_string),
            posted_at: None,
            extra: Default::default(),
        };
        let _ = create_feed_item(service, ON_CALL_DUTY_POLICY_FEED, item).await;
    }

    /// The feed and channels of each policy that hears of an override hear of it added
    /// (`onCreateSuccess`).
    async fn tell_added(&self, service: &PgService, added: &OverrideBefore, author: Option<&str>) {
        let project_id = added.project_id.as_str();
        let told = self.told_of(added).await;
        if told.is_empty() {
            return;
        }
        let zones = self.timezones_of(&added.people()).await;
        let (from, until) = (
            Self::in_zones(added.starts_at, &zones),
            Self::in_zones(added.ends_at, &zones),
        );
        let away = self.person(service, &added.away_user_id, project_id).await;
        let cover = match &added.cover_user_id {
            Some(cover) => Some(self.person(service, cover, project_id).await),
            None => None,
        };
        let what = self
            .what_it_does(
                added,
                &away,
                added.cover_user_id.as_deref().zip(cover.as_ref()),
                (&from, &until),
                true,
            )
            .await;
        for policy in &told {
            let lead = "🔁 Added a User Override Rule for user **";
            let markdown = feed_sentence(lead, &away, policy, what.clone());
            self.write_feed(
                service,
                (project_id, &policy.policy_id),
                "UserOverrideAdded",
                markdown,
                author,
            )
            .await;
            self.post_line(added, policy, author, chat_text::override_added)
                .await;
        }
    }
}

/// A policy whose feed and channels hear of an override: its id, name and page, and, of one on a
/// schedule it pages through, the schedule's name and page.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ToldPolicy {
    policy_id: String,
    name: String,
    link: String,
    schedule: Option<(String, String)>,
    /// Of an override on the policy itself, the names of the schedules it pages through that have
    /// an override of their own for the person meanwhile, which comes first there.
    overridden_schedules: Vec<String>,
}

impl ToldPolicy {
    /// What is `said` of an override, and on which schedules another one comes first.
    fn and_what_comes_first(&self, said: MarkdownText) -> MarkdownText {
        if self.overridden_schedules.is_empty() {
            return said;
        }
        md(
            &[
                "",
                " Their shifts on **",
                "** follow the override on the schedule.",
            ],
            &[m(&said), t(&self.overridden_schedules.join(", "))],
        )
    }
}

/// `mdText`.
fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

fn m(text: &MarkdownText) -> MarkdownArg<'_> {
    MarkdownArg::Markdown(text)
}

fn t(text: &str) -> MarkdownArg<'_> {
    MarkdownArg::Text(text)
}

#[async_trait]
impl ModelHooks for UserOverrideHooks {
    /// An add names who is away, a start before an end, and a cover who is not the person away,
    /// on a schedule or on a policy; one on neither, a global one, takes a grant over the whole
    /// project.
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        if scope_of_write(data)? == Scope::Global {
            check_global_override_access(&create_by.props, Write::Create)?;
        }
        let at = |column: &str| {
            data.get(column)
                .filter(|value| !ou_model_hooks::js::is_falsy(Some(value)))
        };
        let (Some(starts), Some(ends)) = (at("startsAt"), at("endsAt")) else {
            return refuse(TIMES_REQUIRED);
        };
        match (moment_of(starts), moment_of(ends)) {
            (Some(starts), Some(ends)) if starts < ends => {}
            _ => return refuse(START_BEFORE_END),
        }
        let (away, cover) = people_of_write(data)?;
        let Some(away) = away else {
            return refuse(AWAY_REQUIRED);
        };
        if cover.as_deref() == Some(away.as_str()) {
            return refuse(AWAY_IS_COVER);
        }
        Ok(OnCreate::new(create_by))
    }

    /// Once every permission check has let it through: held to the team rule, and to no overlap
    /// with another override of the same person in the same scope.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &on_create.create_by.data;
        let props = &on_create.create_by.props;
        let scope = scope_of_write(data)?;
        let (away, cover) = people_of_write(data)?;
        let candidate = OverridePeople {
            id: None,
            scope: scope.clone(),
            away_user_id: away.clone(),
            cover_user_id: cover.clone(),
        };
        check_team_access(
            ctx,
            Write::Create,
            props,
            &[candidate],
            (None, None),
            &Reach::Create { scope: &scope },
        )
        .await?;
        let project = data
            .get("projectId")
            .and_then(read_id)
            .or_else(|| props.tenant_id.clone());
        if let (Some(pool), Some(project), Some(away), Some(starts), Some(ends)) = (
            &self.pool,
            project,
            away,
            data.get("startsAt").and_then(moment_of),
            data.get("endsAt").and_then(moment_of),
        ) {
            let times = TimesHeld::take([project.clone()]).await;
            refuse_overlap(
                pool,
                &OverrideTimes {
                    id: None,
                    project_id: project,
                    away_user_id: away,
                    scope,
                    starts_at: starts,
                    ends_at: ends,
                },
                props,
            )
            .await?;
            on_create.carry_forward = CarryForward::new(times);
        }
        Ok(())
    }

    /// An override added: told to the policies that hear of it, and who is on call worked out again
    /// at once.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(times) = on_create.carry_forward.take::<TimesHeld>() {
            times.release().await;
        }
        if let Some(added) = before_of(&created) {
            let author = created.get("createdByUserId").and_then(read_id);
            self.tell_added(ctx.service, &added, author.as_deref())
                .await;
            self.tell_who_is_on_call(std::iter::once(&added)).await;
            invalidate_on_duty_policies_projects(self.cache.as_ref(), [added.project_id.as_str()])
                .await;
        }
        Ok(created)
    }

    /// An edit is held to the overrides it writes as they are now: a global one takes a grant
    /// over the whole project, the team rule, what may change of an override and when, and no
    /// overlap from the time it adds.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let read = columns(&BEFORE_COLUMNS);
        let mut rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &read)
            .await?;
        // A time is moved with the project's override times held, read again under the hold.
        let moves = TimesChange::of(&update_by.data);
        let mut times = TimesHeld::default();
        if moves.starts_at.is_some() || moves.ends_at.is_some() {
            let projects: Vec<String> = rows
                .iter()
                .filter_map(|row| row.get("projectId").and_then(read_id))
                .collect();
            times = TimesHeld::take(projects).await;
            rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &read)
                .await?;
        }
        if is_any_global(&rows) {
            check_global_override_access(&update_by.props, Write::Update)?;
        }
        let (sent_away, sent_cover) = people_of_write(&update_by.data)?;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| Uuid::parse_str(&id_of(row, "_id")).ok())
            .collect();
        let overrides: Vec<OverridePeople> = rows.iter().map(OverridePeople::of_row).collect();
        check_team_access(
            ctx,
            Write::Update,
            &update_by.props,
            &overrides,
            (sent_away.as_deref(), sent_cover.as_deref()),
            &Reach::Rows {
                write: Write::Update,
                ids: &ids,
                data: Some(&update_by.data),
            },
        )
        .await?;
        let before: Vec<OverrideBefore> = rows.iter().filter_map(before_of).collect();
        self.check_edit(&mut update_by, &before, sent_cover.as_deref())
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(OverridesBefore {
                rows: before,
                times,
            }),
        ))
    }

    /// An override edited: told to the policies that hear of it, and who is on call worked out
    /// again at once - in the schedules of whoever was away before it too.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let before = on_update
            .carry_forward
            .take::<OverridesBefore>()
            .unwrap_or_default();
        before.times.release().await;
        let author = on_update.update_by.props.user_id.clone();
        let read = columns(&BEFORE_COLUMNS);
        let mut named = before.rows.clone();
        for id in updated_ids {
            let after = ctx
                .service
                .find_one_by_id(ctx.table, *id, Some(&read), &InteractionProps::root())
                .await;
            let after = or_logged(
                after,
                None,
                "An edited user override could not be read again, so its policy is not told what changed",
            );
            let Some(after) = after.as_ref().and_then(before_of) else {
                continue;
            };
            if let Some(was) = before.rows.iter().find(|entry| entry.id == *id) {
                self.tell_changed(ctx.service, was, &after, author.as_deref())
                    .await;
            }
            named.push(after);
        }
        self.tell_who_is_on_call(named.iter()).await;
        invalidate_on_duty_policies_projects(
            self.cache.as_ref(),
            named.iter().map(|entry| entry.project_id.as_str()),
        )
        .await;
        Ok(())
    }

    /// A delete is held to the overrides it removes as they are now: a global one takes a grant
    /// over the whole project, and the team rule.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns(&BEFORE_COLUMNS))
            .await?;
        if is_any_global(&rows) {
            check_global_override_access(&delete_by.props, Write::Delete)?;
        }
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| Uuid::parse_str(&id_of(row, "_id")).ok())
            .collect();
        let overrides: Vec<OverridePeople> = rows.iter().map(OverridePeople::of_row).collect();
        check_team_access(
            ctx,
            Write::Delete,
            &delete_by.props,
            &overrides,
            (None, None),
            &Reach::Rows {
                write: Write::Delete,
                ids: &ids,
                data: None,
            },
        )
        .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(OverridesBefore {
                rows: rows.iter().filter_map(before_of).collect(),
                times: TimesHeld::default(),
            }),
        ))
    }

    /// The overrides removed: each told to the policies that hear of it, and who is on call worked
    /// out again at once.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut removed = on_delete
            .carry_forward
            .take::<OverridesBefore>()
            .unwrap_or_default()
            .rows;
        removed.retain(|entry| deleted_ids.contains(&entry.id));
        let author = on_delete.delete_by.props.user_id.clone();
        for entry in &removed {
            self.tell_removed(ctx.service, entry, author.as_deref())
                .await;
        }
        self.tell_who_is_on_call(removed.iter()).await;
        invalidate_on_duty_policies_projects(
            self.cache.as_ref(),
            removed.iter().map(|entry| entry.project_id.as_str()),
        )
        .await;
        Ok(())
    }
}

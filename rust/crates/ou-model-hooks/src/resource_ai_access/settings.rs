//! The rules a write of what OneUptime AI may do on a resource, or on a Kubernetes cluster, is
//! held to (Node's `ResourceAiAccessSettings`, and the same rules in `KubernetesClusterService`):
//!
//! - the AI fixes mode is one of four, and the command allowlist entries its agent could match
//!   ([`super::allowlist`]) - whoever writes, OneUptime included;
//! - letting AI do *more* - the mode moved up from Off, a command allowed that was not, or a
//!   cluster bound to another Runner - takes a project's owner or admin, or whoever may write
//!   its AI rules; doing less, and the investigation switch, are open to everyone who may edit
//!   the resource;
//! - what the resource's AI agent was told where it runs is not changed here;
//! - a cluster is bound to no Runner but its own in-cluster one ([`super::binding`]);
//! - the `aiAccess*` columns are OneUptime's own;
//! - a person's write that went through marks the resource configured, so an agent that connects
//!   later leaves the settings as chosen, and is told on the resource's feed.

use super::{allowlist, binding, AiResourceType};
use crate::cloud_account::CLOUD_ACCOUNT_FEED;
use crate::cloud_cost_report::holds_any_of;
use crate::deps::DashboardUrl;
use crate::feed::{user_markdown, FeedItem, FeedTable, GRAY_500, YELLOW_500};
use crate::owner_feeds::OWNED_RESOURCES;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, HookContext, InteractionProps, PgRow, PgService,
    UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use sqlx::PgConnection;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// Whether OneUptime AI may look around with read-only commands.
pub const INVESTIGATION: &str = "isAiInvestigationEnabled";
/// How far OneUptime AI may go with fixes.
pub const FIXES_MODE: &str = "aiRemediationMode";
/// When somebody first chose the settings here.
pub const CONFIGURED_AT: &str = "aiAccessConfiguredAt";

/// What OneUptime alone writes (`RESOURCE_AI_ACCESS_SERVER_ONLY_KEYS`).
pub const SERVER_ONLY_COLUMNS: [&str; 3] =
    [CONFIGURED_AT, "aiAccessLastVerifiedAt", "aiAccessLastError"];

/// The two names a cluster's AI access Runner is written under.
pub const RUNNER_KEYS: [&str; 2] = ["aiAccessRunnerId", "aiAccessRunner"];

/// A kind of place OneUptime AI works in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// A resource with an AI agent of its kind.
    Resource(AiResourceType),
    /// A Kubernetes cluster, reached through its Kubernetes AI agent or a Runner inside it.
    KubernetesCluster,
}

impl Place {
    /// The table these places are in.
    pub const fn table(self) -> &'static str {
        match self {
            Self::Resource(kind) => kind.table(),
            Self::KubernetesCluster => "KubernetesCluster",
        }
    }

    /// Their feed.
    pub fn feed(self) -> Option<FeedTable> {
        let table = self.table();
        if table == "CloudAccount" {
            return Some(CLOUD_ACCOUNT_FEED);
        }
        let owned = OWNED_RESOURCES.iter().find(|place| place.table == table);
        owned.map(|place| place.feed)
    }

    /// The column of the changes AI may make there without asking.
    pub const fn allowlist_column(self) -> &'static str {
        match self {
            Self::Resource(_) => "aiCommandAllowlist",
            Self::KubernetesCluster => "aiKubectlCommandAllowlist",
        }
    }

    /// What a feed calls that list.
    const fn allowlist_name(self) -> &'static str {
        match self {
            Self::Resource(_) => "AI command allowlist",
            Self::KubernetesCluster => "kubectl allowlist",
        }
    }

    /// What AI investigates with there, as a feed says it.
    const fn investigates_with(self) -> &'static str {
        match self {
            Self::Resource(_) => "read-only commands",
            Self::KubernetesCluster => "kubectl",
        }
    }

    /// The columns a person may set (`RESOURCE_AI_ACCESS_SETTING_KEYS`,
    /// `AI_ACCESS_SETTING_KEYS`).
    fn setting_columns(self) -> Vec<&'static str> {
        let mut columns = vec![INVESTIGATION, FIXES_MODE, self.allowlist_column()];
        if self == Self::KubernetesCluster {
            columns.extend(RUNNER_KEYS);
        }
        columns
    }
}

/// Who may let OneUptime AI do more on a resource: whoever may write an AI rule that fixes
/// without asking (`RESOURCE_AI_ACCESS_ADMIN_PERMISSIONS`).
pub const ADMIN_PERMISSIONS: [&str; 3] =
    ["ProjectOwner", "ProjectAdmin", "EditAutoRemediationRule"];

/// How far OneUptime AI may go with fixes, least first (`ResourceAiRemediationMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum FixesMode {
    /// No fixes.
    #[default]
    Disabled,
    /// Each one waits for a person.
    RequireApproval,
    /// The safe ones and those on the allowlist are made.
    Automatic,
    /// All but the few that always ask a person.
    BypassApproval,
}

impl FixesMode {
    /// Every mode, least first.
    pub const ALL: [Self; 4] = [
        Self::Disabled,
        Self::RequireApproval,
        Self::Automatic,
        Self::BypassApproval,
    ];

    /// The mode as it is stored.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::RequireApproval => "RequireApproval",
            Self::Automatic => "Automatic",
            Self::BypassApproval => "BypassApproval",
        }
    }

    /// The mode as the AI agent page calls it (`RESOURCE_AI_REMEDIATION_MODE_LABELS`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Off",
            Self::RequireApproval => "Ask for approval",
            Self::Automatic => "Automatic",
            Self::BypassApproval => "Bypass approval",
        }
    }

    /// The mode `value` is, if it is one.
    fn of(value: &Value) -> Option<Self> {
        let name = value.as_str()?;
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }

    /// A stored mode as everything that reads it takes it: what is none of them is off.
    pub fn read_stored(value: Option<&Value>) -> Self {
        value.and_then(Self::of).unwrap_or_default()
    }
}

/// Where a resource's investigation and fixes are set (`AgentAiSettingsSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSource {
    /// Here, in OneUptime.
    OneUptime,
    /// Where its AI agent runs, in its configuration.
    AgentConfiguration,
    /// By its AI agent, which was told nothing and nobody chose here.
    AgentDefaults,
}

impl SettingsSource {
    /// Whether the agent decides them.
    pub const fn is_agent(self) -> bool {
        !matches!(self, Self::OneUptime)
    }

    /// Where the settings of a `place` are set whose agent last reported `posture`
    /// (`getAgentAiSettingsSource`), when somebody chose them here (`is_configured`) or nobody did.
    pub fn reported(place: Place, posture: Option<&Value>, is_configured: bool) -> Self {
        Self::of(reported_settings(place, posture), is_configured)
    }

    /// The same, of an agent that was told its settings, was told none, or says nothing of them.
    const fn of(was_told: Option<bool>, is_configured: bool) -> Self {
        match was_told {
            None => Self::OneUptime,
            Some(true) => Self::AgentConfiguration,
            Some(false) if is_configured => Self::OneUptime,
            Some(false) => Self::AgentDefaults,
        }
    }

    /// How the API names it (`aiSettingsSource`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::OneUptime => "oneuptime",
            Self::AgentConfiguration => "agent_configuration",
            Self::AgentDefaults => "agent_defaults",
        }
    }
}

/// A resource's AI access before a person's write (`ResourceAiAccessSettingsSnapshot`), as
/// what reads it takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The resource's project.
    pub project_id: Option<String>,
    /// Whether AI may investigate.
    pub investigation: bool,
    /// How far it may go with fixes.
    pub fixes: FixesMode,
    /// What it may change without asking.
    pub allowlist: Vec<String>,
    /// The Runner a cluster is reached through, when one is bound.
    pub runner_id: Option<String>,
    /// Whether somebody chose the settings here before.
    pub is_configured: bool,
    /// Where investigation and fixes are set.
    pub source: SettingsSource,
}

impl Settings {
    /// What a resource nobody configured has (`NEVER_CONFIGURED_RESOURCE_AI_ACCESS`).
    pub fn never_configured(project_id: Option<String>) -> Self {
        Self {
            project_id,
            investigation: true,
            fixes: FixesMode::Disabled,
            allowlist: Vec::new(),
            runner_id: None,
            is_configured: false,
            source: SettingsSource::OneUptime,
        }
    }

    fn of_row(place: Place, row: &PgRow) -> Self {
        Self {
            project_id: row.get("projectId").and_then(relation_id::read),
            investigation: row.get(INVESTIGATION) == Some(&Value::Bool(true)),
            fixes: FixesMode::read_stored(row.get(FIXES_MODE)),
            allowlist: allowlist::read_stored(row.get(place.allowlist_column())),
            runner_id: row.get(RUNNER_KEYS[0]).and_then(relation_id::read),
            is_configured: row.get(CONFIGURED_AT).is_some_and(|at| !at.is_null()),
            source: SettingsSource::OneUptime,
        }
    }
}

/// What a person's write of a resource's AI access found, by resource: handed to the update's
/// success hook.
#[derive(Debug, Clone, Default)]
pub struct AccessWrite {
    /// Each resource's settings before the write, by its id in lowercase.
    pub before: BTreeMap<String, Settings>,
}

/// Whether `data` writes a setting a person may (a `null` clears one, so it writes it).
pub fn writes_a_setting(place: Place, data: &PgRow) -> bool {
    place
        .setting_columns()
        .iter()
        .any(|key| data.contains_key(*key))
}

/// Whether `written` turns Fixes on, in whichever mode (`doesTurnFixesOn`).
pub(super) fn turns_fixes_on(written: &PgRow) -> bool {
    FixesMode::read_stored(written.get(FIXES_MODE)) != FixesMode::Disabled
}

/// Whether an update of `place` is one these rules check.
pub fn writes_ai_access(place: Place, data: &PgRow) -> bool {
    writes_a_setting(place, data)
        || SERVER_ONLY_COLUMNS
            .iter()
            .any(|key| data.contains_key(*key))
}

/// The Runner `data` binds, under either of its names; none for a write that clears it.
pub fn bound_runner(data: &PgRow) -> Option<String> {
    RUNNER_KEYS
        .iter()
        .find_map(|key| data.get(*key).and_then(relation_id::read))
}

/// Why a write that is not OneUptime's carries a column that is (`getServerOnlyColumnRefusal`).
fn server_only_refusal(data: &PgRow) -> Option<String> {
    let written: Vec<&str> = SERVER_ONLY_COLUMNS
        .into_iter()
        .filter(|key| data.contains_key(*key))
        .collect();
    (!written.is_empty()).then(|| {
        format!(
            "{} {} written by OneUptime itself and cannot be set through the API.",
            written.join(", "),
            if written.len() == 1 { "is" } else { "are" }
        )
    })
}

/// Refuses a write that is not OneUptime's and holds what OneUptime alone writes.
pub fn refuse_server_only(data: &PgRow, props: &InteractionProps) -> Result<(), DbError> {
    match server_only_refusal(data) {
        Some(refusal) if !props.is_root => Err(DbError::NotAuthorized(refusal)),
        _ => Ok(()),
    }
}

/// Refuses a mode that is none, and an allowlist that could pre-approve nothing, and puts the
/// allowlist in the one shape it is read in (`validateSettings`).
fn validate(place: Place, data: &mut PgRow) -> Result<(), DbError> {
    if let Some(mode) = data.get(FIXES_MODE) {
        if FixesMode::of(mode).is_none() {
            let modes = FixesMode::ALL.map(FixesMode::name).join(", ");
            return Err(DbError::BadData(format!(
                "AI remediation mode must be one of {modes} (got {mode})."
            )));
        }
    }
    let column = place.allowlist_column();
    if let Some(value) = data.get(column) {
        let stored = allowlist::normalize_for_write(place, value)?;
        data.insert(column.to_string(), json!(stored));
    }
    Ok(())
}

/// Whether `data` lets AI do more than `current` does: the mode moved up, a command allowed that
/// was not, or a cluster bound to another Runner. A value the resource has already loosens
/// nothing (`getLoosening`, `getAiAccessLoosening`).
pub fn loosens(place: Place, data: &PgRow, current: &Settings) -> bool {
    let moves_up = data
        .get(FIXES_MODE)
        .is_some_and(|mode| FixesMode::read_stored(Some(mode)) > current.fixes);
    let allows_more = data.get(place.allowlist_column()).is_some_and(|list| {
        allowlist::read_stored(Some(list))
            .iter()
            .any(|entry| !current.allowlist.contains(entry))
    });
    let binds_another = place == Place::KubernetesCluster
        && bound_runner(data).is_some_and(|runner| {
            current
                .runner_id
                .as_deref()
                .is_none_or(|current| !current.eq_ignore_ascii_case(&runner))
        });
    moves_up || allows_more || binds_another
}

/// What somebody who may not let AI do more is told (`getResourceAiAccessAdminRefusal`,
/// `getAiAccessAdminRefusal`).
pub fn admin_refusal(place: Place) -> String {
    let titles: Vec<&str> = ADMIN_PERMISSIONS
        .iter()
        .map(|permission| ou_schema_ir::permission_title(permission).unwrap_or(permission))
        .collect();
    let (there, more, name) = match place {
        Place::Resource(kind) => (
            kind.sentence_name(),
            "turn AI fixes on or give them more autonomy, or add command allowlist patterns",
            kind.sentence_name(),
        ),
        Place::KubernetesCluster => (
            "Kubernetes cluster",
            "turn AI fixes on or give them more autonomy, add kubectl allowlist patterns, or bind a Runner",
            "cluster",
        ),
    };
    format!(
        "You need one of these permissions to let OneUptime AI do more on a {there} ({more}): {}. Anyone who may edit the {name} can still turn AI fixes off or down to Ask for approval, and remove allowlist patterns.",
        titles.join(", ")
    )
}

/// Why `props` may not write `data` over `current`, or `None`: letting AI do more is asked for
/// in each resource's own project, and with no project to ask about it is refused
/// (`getLooseningRefusal`).
fn loosening_refusal<'a>(
    place: Place,
    data: &PgRow,
    props: &InteractionProps,
    current: impl Iterator<Item = &'a Settings>,
) -> Option<String> {
    let mut current = current.peekable();
    let is_allowed_over = |settings: &Settings| {
        !loosens(place, data, settings)
            || settings
                .project_id
                .as_deref()
                .is_some_and(|project_id| holds_any_of(props, project_id, &ADMIN_PERMISSIONS))
    };
    // With no row to write, the answer says nothing of whether there is one.
    let is_allowed = if current.peek().is_some() {
        current.all(is_allowed_over)
    } else {
        is_allowed_over(&Settings::never_configured(props.normalized_tenant_id()))
    };
    (!is_allowed).then(|| admin_refusal(place))
}

/// What somebody changing what the resource's AI agent sets is told
/// (`getAgentSetResourceAiAccessRefusal`, `getAgentSetAiAccessRefusal`).
fn agent_set_refusal(place: Place, source: SettingsSource) -> String {
    let Place::Resource(kind) = place else {
        let whose = if source == SettingsSource::AgentDefaults {
            " (its defaults: the Kubernetes agent chart sets neither aiAgent.investigation nor aiAgent.fixes)"
        } else {
            "'s configuration"
        };
        return format!(
            "What OneUptime AI may do on this cluster is set by its Kubernetes AI agent{whose}, so AI investigation and fixes cannot be changed here. Set aiAgent.investigation and aiAgent.fixes on the Kubernetes agent chart instead; the cluster's AI agent page (AI \u{2192} Agent) shows the command for each option."
        );
    };
    let name = kind.sentence_name();
    let whose = if source == SettingsSource::AgentDefaults {
        " (its defaults: neither ONEUPTIME_AI_INVESTIGATION nor ONEUPTIME_AI_FIXES is set where it runs)"
    } else {
        "'s configuration"
    };
    format!(
        "What OneUptime AI may do on this {name} is set by its {}{whose}, so AI investigation and fixes cannot be changed here. Set ONEUPTIME_AI_INVESTIGATION and ONEUPTIME_AI_FIXES where the agent runs instead; the {name}'s AI agent page shows how for each option.",
        kind.agent_name()
    )
}

/// Why `data` changes investigation or fixes on one of `current` whose agent sets them, or
/// `None`; a value the resource has already changes nothing (`getAgentSetSettingsRefusal`).
fn agent_set_settings_refusal<'a>(
    place: Place,
    data: &PgRow,
    current: impl Iterator<Item = &'a Settings>,
) -> Option<String> {
    current
        .filter(|settings| settings.source.is_agent())
        .find(|settings| {
            let changes_investigation = data.get(INVESTIGATION).is_some_and(|investigation| {
                (investigation == &Value::Bool(true)) != settings.investigation
            });
            let changes_fixes = data
                .get(FIXES_MODE)
                .is_some_and(|mode| FixesMode::read_stored(Some(mode)) != settings.fixes);
            changes_investigation || changes_fixes
        })
        .map(|settings| agent_set_refusal(place, settings.source))
}

/// What a create may hold. Whoever creates a resource does not say what AI may do on it: nobody
/// may set these columns on a create, and one that does is refused after its hooks.
pub fn check_create(place: Place, create_by: &mut CreateBy) -> Result<(), DbError> {
    validate(place, &mut create_by.data)?;
    refuse_server_only(&create_by.data, &create_by.props)
}

/// The rules of an update (`checkUpdate`): what it found of the resources it writes, held to
/// them, when it is a person's write of a setting.
pub async fn check_update(
    ctx: HookContext<'_>,
    place: Place,
    update_by: &mut UpdateBy,
) -> Result<Option<AccessWrite>, DbError> {
    validate(place, &mut update_by.data)?;
    refuse_server_only(&update_by.data, &update_by.props)?;
    if update_by.props.is_root || !writes_a_setting(place, &update_by.data) {
        return Ok(None);
    }
    let select: Map<String, Value> = ["_id", "projectId", CONFIGURED_AT]
        .into_iter()
        .chain(place.setting_columns())
        .chain((place == Place::KubernetesCluster).then_some(binding::IDENTIFIER))
        .filter(|column| *column != RUNNER_KEYS[1])
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let mut before: BTreeMap<String, Settings> = rows
        .iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(relation_id::read)?;
            Some((id.to_ascii_lowercase(), Settings::of_row(place, row)))
        })
        .collect();
    read_sources(ctx.service, place, &mut before).await;

    // Where a setting lives is not who may change it: nobody changes the agent's here.
    if let Some(refusal) = agent_set_settings_refusal(place, &update_by.data, before.values()) {
        return Err(DbError::BadData(refusal));
    }
    if !update_by.props.is_master_admin {
        let refusal = loosening_refusal(place, &update_by.data, &update_by.props, before.values());
        if let Some(refusal) = refusal {
            return Err(DbError::NotAuthorized(refusal));
        }
        update_by.writes.push(Arc::new(LetsNoMore {
            place,
            props: update_by.props.clone(),
        }));
    }
    if place == Place::KubernetesCluster {
        binding::check_update(ctx.service, &update_by.data, &rows).await?;
    }
    Ok(Some(AccessWrite { before }))
}

/// Holds the write of somebody who may not let AI do more to the settings that are there when it
/// is written: what an admin has turned down since the write was checked is not taken back.
#[derive(Debug)]
struct LetsNoMore {
    place: Place,
    props: InteractionProps,
}

#[async_trait]
impl WritesWithRecord for LetsNoMore {
    fn columns(&self) -> &'static [&'static str] {
        match self.place {
            Place::Resource(_) => &["projectId", FIXES_MODE, "aiCommandAllowlist"],
            Place::KubernetesCluster => &[
                "projectId",
                FIXES_MODE,
                "aiKubectlCommandAllowlist",
                RUNNER_KEYS[0],
            ],
        }
    }

    async fn write(
        &self,
        _connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let found = Settings::of_row(self.place, before);
        match loosening_refusal(self.place, after, &self.props, std::iter::once(&found)) {
            Some(refusal) => Err(DbError::NotAuthorized(refusal)),
            None => Ok(()),
        }
    }
}

/// Whether an agent's `posture` says its settings were told to it, or nothing when it reports
/// none. A resource's that does not name the resource is none its agent reports.
fn reported_settings(place: Place, posture: Option<&Value>) -> Option<bool> {
    let posture = posture.and_then(Value::as_object)?;
    let names = |key: &str| {
        posture
            .get(key)
            .and_then(Value::as_str)
            .map(crate::js::trim)
            .filter(|name| !name.is_empty())
    };
    let is_an_agent_s = match place {
        Place::Resource(_) => {
            names("resourceType").is_some_and(|name| AiResourceType::from_name(name).is_some())
                && names("resourceIdentifier").is_some()
        }
        Place::KubernetesCluster => true,
    };
    if !is_an_agent_s {
        return None;
    }
    match posture.get("aiSettings") {
        None | Some(Value::Null) => None,
        Some(settings) => Some(settings.get("isConfigured") == Some(&Value::Bool(true))),
    }
}

/// Where each resource's investigation and fixes are set (`readAiSettingsSources`,
/// `readKubernetesAiAgents`): by its AI agent when that says it was told, or when it was not and
/// nobody chose here. When the agents cannot be read, every resource is taken as set by its own,
/// so no change slips past one.
async fn read_sources(
    service: &PgService,
    place: Place,
    settings: &mut BTreeMap<String, Settings>,
) {
    let mut by_project: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, settings) in settings.iter() {
        let project_id = settings.project_id.clone().unwrap_or_default();
        by_project.entry(project_id).or_default().push(id.clone());
    }
    for (project_id, ids) in by_project {
        let agents = if project_id.is_empty() {
            None
        } else {
            match read_agents(service, place, &project_id, &ids).await {
                Ok(agents) => Some(agents),
                Err(error) => {
                    tracing::error!(
                        "Could not read where the AI settings of {place:?} rows of project {project_id} are set; they are taken as set by their agents: {error}"
                    );
                    None
                }
            }
        };
        for id in ids {
            let Some(settings) = settings.get_mut(&id) else {
                continue;
            };
            settings.source = match &agents {
                None => SettingsSource::AgentConfiguration,
                Some(agents) => {
                    let was_told = agents.get(&id).copied().flatten();
                    SettingsSource::of(was_told, settings.is_configured)
                }
            };
        }
    }
}

/// What the AI agent of each of `ids` says of its settings: whether they were told to it, or
/// nothing when it reports none (`ResourceAiAgentService.findAgentsForResources`,
/// `KubernetesAiAgentService.findForClusters`).
async fn read_agents(
    service: &PgService,
    place: Place,
    project_id: &str,
    ids: &[String],
) -> Result<BTreeMap<String, Option<bool>>, DbError> {
    let (table, id_column) = match place {
        Place::Resource(_) => ("ResourceAiAgent", "resourceId"),
        Place::KubernetesCluster => ("KubernetesAiAgent", "kubernetesClusterId"),
    };
    let table = find_table(table)
        .ok_or_else(|| DbError::Database(format!("No table is named {table}.")))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert(
        id_column.to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    if let Place::Resource(kind) = place {
        query.insert("resourceType".to_string(), json!(kind.name()));
    }
    let select: Map<String, Value> = ["_id", id_column, "posture"]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| {
            let id = row.get(id_column).and_then(relation_id::read)?;
            Some((
                id.to_ascii_lowercase(),
                reported_settings(place, row.get("posture")),
            ))
        })
        .collect())
}

/// One change of a resource's AI access, as its feed tells it
/// (`ResourceAiAccessFeedItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessChange {
    /// What changed and who changed it.
    pub told: String,
    /// The same at more length.
    pub more: String,
    /// Yellow when AI may do more now.
    pub color: &'static str,
}

impl AccessChange {
    /// The change as a line of the feed of the resource `record_id`, of the kind `event_type`.
    pub fn into_feed_item(
        self,
        teller: Teller<'_>,
        record_id: &str,
        event_type: String,
    ) -> FeedItem {
        FeedItem {
            record_id: record_id.to_string(),
            project_id: teller.project_id.to_string(),
            event_type,
            feed_info_in_markdown: self.told,
            more_information_in_markdown: Some(self.more),
            display_color: Some(self.color.to_string()),
            user_id: teller.user_id.map(str::to_string),
            ..FeedItem::default()
        }
    }
}

/// What an update changed of a resource's AI access, a line a setting; nothing for one that
/// wrote what was there (`describeChanges`). Which Runner a cluster was bound to is its own
/// hooks' to say.
pub fn describe_changes(place: Place, data: &PgRow, before: &Settings) -> Vec<MarkdownText> {
    let mut changes = Vec::new();
    if let Some(investigation) = data.get(INVESTIGATION) {
        let is_on = investigation == &Value::Bool(true);
        if is_on != before.investigation {
            changes.push(FeedMarkdown::template(
                &["AI investigation with ", " turned **", "**"],
                &[
                    MarkdownArg::Text(place.investigates_with()),
                    MarkdownArg::Text(if is_on { "on" } else { "off" }),
                ],
            ));
        }
    }
    if let Some(mode) = data.get(FIXES_MODE) {
        let mode = FixesMode::read_stored(Some(mode));
        if mode != before.fixes {
            changes.push(FeedMarkdown::template(
                &["AI remediation changed from **", "** to **", "**"],
                &[
                    MarkdownArg::Text(before.fixes.label()),
                    MarkdownArg::Text(mode.label()),
                ],
            ));
        }
    }
    if let Some(list) = data.get(place.allowlist_column()) {
        let entries = allowlist::read_stored(Some(list));
        let name = MarkdownArg::Text(place.allowlist_name());
        if entries != before.allowlist {
            changes.push(if entries.is_empty() {
                FeedMarkdown::template(&["", " cleared"], &[name])
            } else {
                let count = pattern_count(entries.len());
                let was = format!(" (was {})", pattern_count(before.allowlist.len()));
                FeedMarkdown::template(
                    &["", " changed to ", "", ""],
                    &[name, MarkdownArg::Text(&count), MarkdownArg::Text(&was)],
                )
            });
        }
    }
    changes
}

/// "none", "1 pattern", "3 patterns".
fn pattern_count(count: usize) -> String {
    match count {
        0 => "none".to_string(),
        1 => "1 pattern".to_string(),
        count => format!("{count} patterns"),
    }
}

/// Who a feed says changed something: a person as a link, "A user" when they cannot be named,
/// and an API key for a write without one. The first is bold, as a line begins with it.
pub async fn changed_by(teller: Teller<'_>) -> Result<(MarkdownText, MarkdownText), DbError> {
    let Some(user_id) = teller.user_id else {
        return Ok((
            FeedMarkdown::template(&["An API key"], &[]),
            FeedMarkdown::template(&["An API key (no user)"], &[]),
        ));
    };
    let person = user_markdown(
        teller.service,
        teller.dashboard_url,
        user_id,
        Some(teller.project_id),
    )
    .await?;
    let person = if person.is_empty() {
        FeedMarkdown::template(&["A user"], &[])
    } else {
        person
    };
    let bold = FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Markdown(&person)]);
    Ok((bold, person))
}

/// Whose write an update was, and where the dashboard is: what a feed line names them by.
#[derive(Debug, Clone, Copy)]
pub struct Teller<'a> {
    /// The service the line reads through.
    pub service: &'a PgService,
    /// Where the dashboard is.
    pub dashboard_url: &'a DashboardUrl,
    /// Who made the write; nobody for an API key's.
    pub user_id: Option<&'a str>,
    /// The resource's project.
    pub project_id: &'a str,
}

/// What a resource's feed says of a person's write `data` of its AI access that made `changes`
/// to what was there `before`. `link` names the resource.
pub async fn access_change(
    place: Place,
    teller: Teller<'_>,
    data: &PgRow,
    before: &Settings,
    changes: &[MarkdownText],
    link: &MarkdownText,
) -> Result<AccessChange, DbError> {
    let (actor, person) = changed_by(teller).await?;
    let lines: Vec<MarkdownArg<'_>> = changes.iter().map(MarkdownArg::Markdown).collect();
    let told = FeedMarkdown::template(
        &[
            "\u{1F916} ",
            " changed what OneUptime AI may do on ",
            ":\n\n",
            "",
        ],
        &[
            MarkdownArg::Markdown(&actor),
            MarkdownArg::Markdown(link),
            MarkdownArg::Markdown(&FeedMarkdown::bullet_list(&lines, None)),
        ],
    );
    let mut more =
        FeedMarkdown::template(&["**Changed by**: ", ""], &[MarkdownArg::Markdown(&person)])
            .into_string();
    let entries: Vec<MarkdownText> = allowlist::read_stored(data.get(place.allowlist_column()))
        .iter()
        .map(|entry| FeedMarkdown::code(entry))
        .collect();
    if !entries.is_empty() {
        let entries: Vec<MarkdownArg<'_>> = entries.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::template(
            &["**", "**:\n\n", ""],
            &[
                MarkdownArg::Text(place.allowlist_name()),
                MarkdownArg::Markdown(&FeedMarkdown::bullet_list(&entries, None)),
            ],
        );
        more.push_str("\n\n");
        more.push_str(list.as_str());
    }
    Ok(AccessChange {
        told: told.into_string(),
        more,
        color: if loosens(place, data, before) {
            YELLOW_500
        } else {
            GRAY_500
        },
    })
}

/// Marks the resources a person's write reached as configured here, once and for good
/// (`markConfigured`): an agent that connects later leaves every setting as chosen. One whose
/// agent sets investigation and fixes had neither chosen by the write, and is left alone.
pub async fn mark_configured(
    ctx: HookContext<'_>,
    write: &AccessWrite,
    updated_ids: &[Uuid],
) -> Result<(), DbError> {
    let ids: Vec<String> = updated_ids
        .iter()
        .map(Uuid::to_string)
        .filter(|id| {
            write
                .before
                .get(id)
                .is_none_or(|settings| !settings.source.is_agent())
        })
        .collect();
    stamp_once(ctx, ids, CONFIGURED_AT).await
}

/// Writes now into `column` of the rows `ids` that hold nothing there, as OneUptime: what
/// happened first stays.
pub async fn stamp_once(
    ctx: HookContext<'_>,
    ids: Vec<String>,
    column: &'static str,
) -> Result<(), DbError> {
    if ids.is_empty() {
        return Ok(());
    }
    let query: Map<String, Value> = [
        (
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        ),
        (column.to_string(), json!({ "_type": "IsNull" })),
    ]
    .into_iter()
    .collect();
    let data: PgRow = [(column.to_string(), json!(Utc::now().to_rfc3339()))]
        .into_iter()
        .collect();
    let update = UpdateBy::new(query, data, InteractionProps::root());
    ctx.service.update_by(ctx.table, update).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: Place = Place::Resource(AiResourceType::Host);

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_mode_that_is_none_is_refused_whoever_writes_it() {
        let mut data = row(json!({ "aiRemediationMode": "Sometimes" }));
        assert!(matches!(
            validate(HOST, &mut data),
            Err(DbError::BadData(message))
                if message == "AI remediation mode must be one of Disabled, RequireApproval, Automatic, BypassApproval (got \"Sometimes\")."
        ));
        let mut data = row(json!({ "aiRemediationMode": null }));
        assert!(validate(HOST, &mut data).is_err());
    }

    #[test]
    fn an_allowlist_is_stored_in_the_shape_it_is_read_in() {
        let mut data = row(json!({ "aiCommandAllowlist": "[\" systemctl restart nginx \"]" }));
        assert!(validate(HOST, &mut data).is_ok());
        assert_eq!(
            data.get("aiCommandAllowlist"),
            Some(&json!(["systemctl restart nginx"]))
        );
        let mut data = row(json!({ "aiCommandAllowlist": "" }));
        assert!(validate(HOST, &mut data).is_ok());
        assert_eq!(data.get("aiCommandAllowlist"), Some(&Value::Null));
    }

    #[test]
    fn only_a_mode_moved_up_or_a_command_not_allowed_before_loosens() {
        let current = Settings {
            fixes: FixesMode::RequireApproval,
            allowlist: vec!["systemctl restart nginx".to_string()],
            ..Settings::never_configured(None)
        };
        for (data, expected) in [
            (json!({ "aiRemediationMode": "Automatic" }), true),
            (json!({ "aiRemediationMode": "RequireApproval" }), false),
            (json!({ "aiRemediationMode": "Disabled" }), false),
            (json!({ "isAiInvestigationEnabled": true }), false),
            (json!({ "aiCommandAllowlist": null }), false),
            (
                json!({ "aiCommandAllowlist": ["systemctl restart nginx"] }),
                false,
            ),
            (
                json!({ "aiCommandAllowlist": ["systemctl restart nginx", "systemctl restart *"] }),
                true,
            ),
        ] {
            assert_eq!(
                loosens(HOST, &row(data.clone()), &current),
                expected,
                "{data}"
            );
        }
        // What was stored and is no mode was off, so any mode is more.
        assert_eq!(
            FixesMode::read_stored(Some(&json!("Full"))),
            FixesMode::Disabled
        );
    }

    #[test]
    fn letting_ai_do_more_is_asked_for_in_the_resource_s_own_project() {
        let nobody = InteractionProps {
            tenant_id: Some("6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4".to_string()),
            ..InteractionProps::public()
        };
        let more = row(json!({ "aiRemediationMode": "RequireApproval" }));
        let less = row(json!({ "isAiInvestigationEnabled": false }));
        let kind = Place::Resource(AiResourceType::DockerHost);
        let refusal = loosening_refusal(kind, &more, &nobody, std::iter::empty());
        assert_eq!(refusal, Some(admin_refusal(kind)));
        assert_eq!(
            loosening_refusal(kind, &less, &nobody, std::iter::empty()),
            None
        );
        let nowhere = Settings::never_configured(None);
        assert!(loosening_refusal(kind, &more, &nobody, std::iter::once(&nowhere)).is_some());
        assert!(admin_refusal(kind).starts_with(
            "You need one of these permissions to let OneUptime AI do more on a Docker host (turn AI fixes on or give them more autonomy, or add command allowlist patterns): Project Owner, Project Admin, "
        ));
    }

    #[test]
    fn what_the_agent_sets_is_not_changed_here() {
        let kind = Place::Resource(AiResourceType::AwsAccount);
        let of = |source| Settings {
            source,
            ..Settings::never_configured(None)
        };
        let change = row(json!({ "aiRemediationMode": "Automatic" }));
        let same = row(
            json!({ "aiRemediationMode": "Disabled", "isAiInvestigationEnabled": true, "aiCommandAllowlist": [] }),
        );
        let refusal = |data: &PgRow, source| {
            agent_set_settings_refusal(kind, data, std::iter::once(&of(source)))
        };
        assert_eq!(refusal(&change, SettingsSource::OneUptime), None);
        assert_eq!(refusal(&same, SettingsSource::AgentConfiguration), None);
        assert_eq!(
            refusal(&change, SettingsSource::AgentConfiguration).as_deref(),
            Some("What OneUptime AI may do on this AWS account is set by its Cloud AI agent's configuration, so AI investigation and fixes cannot be changed here. Set ONEUPTIME_AI_INVESTIGATION and ONEUPTIME_AI_FIXES where the agent runs instead; the AWS account's AI agent page shows how for each option.")
        );
        assert!(refusal(&change, SettingsSource::AgentDefaults)
            .is_some_and(|refusal| refusal.contains("(its defaults: neither")));
    }

    #[test]
    fn an_agent_is_read_as_it_reports_itself() {
        let posture = |settings: Value| json!({ "resourceType": "Host", "resourceIdentifier": "web-1", "aiSettings": settings });
        assert_eq!(
            reported_settings(HOST, Some(&posture(json!({ "isConfigured": true })))),
            Some(true)
        );
        // Reported but unreadable: the agent's still, as its defaults.
        assert_eq!(
            reported_settings(HOST, Some(&posture(json!("on")))),
            Some(false)
        );
        assert_eq!(reported_settings(HOST, Some(&posture(Value::Null))), None);
        assert_eq!(
            reported_settings(
                HOST,
                Some(&json!({ "aiSettings": { "isConfigured": true } }))
            ),
            None
        );
        assert_eq!(reported_settings(HOST, None), None);
    }

    #[test]
    fn a_feed_tells_each_setting_that_changed() {
        let before = Settings {
            allowlist: vec!["a b c".to_string()],
            ..Settings::never_configured(None)
        };
        let told = |data: Value| -> Vec<String> {
            describe_changes(HOST, &row(data), &before)
                .into_iter()
                .map(MarkdownText::into_string)
                .collect()
        };
        assert_eq!(
            told(json!({
                "isAiInvestigationEnabled": false,
                "aiRemediationMode": "BypassApproval",
                "aiCommandAllowlist": ["a b c", "d e f"]
            })),
            [
                "AI investigation with read-only commands turned **off**",
                "AI remediation changed from **Off** to **Bypass approval**",
                "AI command allowlist changed to 2 patterns (was 1 pattern)",
            ]
        );
        assert_eq!(
            told(json!({ "aiCommandAllowlist": null })),
            ["AI command allowlist cleared"]
        );
        assert!(told(json!({
            "isAiInvestigationEnabled": true,
            "aiRemediationMode": "Disabled",
            "aiCommandAllowlist": ["a b c"]
        }))
        .is_empty());
    }
}

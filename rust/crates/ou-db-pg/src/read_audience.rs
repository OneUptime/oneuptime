//! What every reader of a subject may read (Node's `Types/BaseDatabase/ReadAudience` and
//! `ReadAudiencePermission`, #9576, #9612), for a run of OneUptime's own whose writing all of
//! them read: an AI investigation's report in its incident's feed, a code fix's pull request,
//! the brief a coding agent is told of what OneUptime remembers of a repository.
//!
//! The run reads as OneUptime, held to the audience's project, and each of its reads is narrowed
//! here, as the permission layer narrows a person's by their grants. One rule for every kind of
//! record:
//!
//! - A KIND NOBODY IS NARROWED ON IS READ WHOLE. Owners and labels are how a project sets a
//!   record apart for some of its people: a role limited to what its members own, or to some
//!   labels, reads only what is set apart for it, and a team blocked from a label never reads
//!   what carries it. When no team, custom role or API key of the project holds a permission that
//!   reads the kind (its own read permissions, a role that grants them - Project Member, Viewer -
//!   or the operational resources' wildcard) only by owner, owners narrow nobody's reads of it;
//!   the same for labels. Everyone who may read the subject and the kind then reads all of it, so
//!   the run reads all of it - the many projects that set no permission scope read as before.
//! - A KIND SOMEBODY IS NARROWED ON is read as nobody in particular may read it (#9562): none that
//!   an owner sets apart, when some read of it is limited to owners; none that a label sets apart,
//!   when some read of it is limited to or blocked from labels.
//! - WHAT THE SUBJECT NAMES ITSELF is read whoever owns it and whatever labels it carries
//!   ([`ReadAudience::named`]).
//! - A PRIVATE INCIDENT, ALERT OR EPISODE is read by its owners alone, so never by the run, unless
//!   it is the subject.
//! - A RECORD READ THROUGH OTHERS - a status timeline through its monitor, a note through its
//!   incident, a team note through its service, an announcement through its status pages - is left
//!   out with any record it names that is left out: the records the label rule weighs a model
//!   without labels of its own by ([`crate::labelled_references`]), those it is on a list of, and
//!   the one a model without owners of its own takes them from
//!   ([`crate::owned_scope::owned_through`]). One that belongs to a record without labels goes
//!   with what that one names in its turn: a security case's note with the case's incident. A
//!   permission of its own held only by owner or label narrows it through them as well. All of it
//!   is one condition on the record's id ([`ReadAudience::kept_condition`]).
//! - A RUN OF ONEUPTIME AI is left out with the insight, the exception or the service it is for,
//!   which the audience reads as it reads any other ([`crate::ai_run_privacy`]).
//!
//! What is set apart stays so once it is deleted, as its telemetry is kept longer: its logs and
//! traces, its exceptions, and what else names it by its id ([`crate::deleted_resource_limits`]).
//!
//! What is left out is never named, counted or reached through: each read's own query leaves it
//! out. The names of the records joined onto a record that is read (an alert's monitor) are read
//! with it, as the permission layer reads them for a person.
//!
//! "Nobody in particular" approximates what every reader may read: a role limited to what its
//! members own still reads the names of records nobody set apart. Working out every reader's
//! grants would read every member's permissions for every read; nobody set those records apart
//! from anyone.
//!
//! Who narrows what is read off the project's permission rows by
//! [`crate::read_audience_reader`].

use std::collections::BTreeMap;

use ou_schema_ir::{pg_tables, PgTableDescriptor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::ai_run_privacy;
use crate::deleted_resource_limits::{self, has_telemetry, SetApartKinds};
use crate::hooks::FindBy;
use crate::labelled_references::{followed_references, labelled_references, FollowedReference};
use crate::metadata::{
    find_column, find_table, operational_wildcard_for, OwnerTableEntry, OwnerTableRegistry,
};
use crate::owned_scope::{leaves_reads_alone, owned_through};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{quote_ident, ParamBinder, ScopePredicate, SqlParam};
use crate::rbac::{label_join_of, labelled_parent_list, RbacEngine};

/// The kinds whose private records their owners alone read (`PRIVATE_KINDS`): never read for an
/// audience, unless named.
pub const PRIVATE_KINDS: [&str; 4] = ["Incident", "Alert", "IncidentEpisode", "AlertEpisode"];

/// The column a private kind marks its private records by (`PRIVATE_COLUMN`).
pub const PRIVATE_COLUMN: &str = "isPrivate";

/// Who reads what a run of OneUptime's own writes (Node's `ReadAudience`): worked out once per run
/// ([`crate::read_audience_reader::for_subject`]), plain data, and every read made for it is
/// narrowed by it ([`ReadAudience::find_by`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadAudience {
    /// The project the run reads.
    pub project_id: Uuid,
    /// The permissions some team, custom role or API key of the project holds only for the
    /// records its members or the team own (an allow row scoped to Owned), each once. For a run
    /// posted only where its subject is read (a security case's triage, #9632), only those of a
    /// team or key that reaches somebody who may read the subject.
    pub owned_only_permissions: Vec<String>,
    /// The permissions some team, custom role or API key of the project holds only for records
    /// carrying some labels, or is blocked from for some labels, each once.
    pub labelled_permissions: Vec<String>,
    /// What the subject names itself, by model name (`"Monitor"`, `"Host"`): its own record and
    /// those its Affected Resources list, a security case's declared incident, what an AI insight
    /// is about, and what a run about it acts on. Ids are lower case. Read whoever owns them and
    /// whatever labels they carry.
    pub named: BTreeMap<String, Vec<String>>,
    /// The telemetry-owning resources (services, hosts, clusters, monitors...) a telemetry read
    /// leaves out: the ones set apart by an owner or a label on a kind some reader reads only by
    /// owner or label, the subject's own excepted. Lower case.
    pub telemetry_blocked_ids: Vec<String>,
    /// The cloud accounts left out the same way, with what was changed in them and what they cost.
    /// Told apart from the resources above, as a change made in the cloud names its account in an
    /// attribute and no resource as its own. Lower case.
    #[serde(default)]
    pub cloud_account_blocked_ids: Vec<String>,
}

/// Whether the permissions of a record read through others are held only by owner or label
/// themselves (`NarrowedThrough`): the records it names are then weighed by their owners, or
/// their labels, whatever their own kind's permissions say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NarrowedThrough {
    /// Held only by owner.
    pub owners: bool,
    /// Held only by label, or blocked by one.
    pub labels: bool,
}

/// One condition a read for an audience puts on a row (the conditions Node's `QueryHelper` writes
/// for `ReadAudiencePermission`). Each is TRUE or FALSE, never NULL, so that [`Self::Not`] of it
/// is one too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudienceCondition {
    /// `column` is off: NULL or FALSE (`QueryHelper.isFalseOrNull`) - an incident that is not
    /// private.
    FlagOff {
        /// The flag (`"isPrivate"`).
        column: String,
    },
    /// No live row of the kind's owner tables names the row, neither a person's nor a team's
    /// (`OwnedByFilter.getIdCondition` with `OwnedByMatch.NoOwner`).
    OwnedByNobody {
        /// The table of its owners who are people (`"MonitorOwnerUser"`).
        user_table: String,
        /// The table of its owners that are teams (`"MonitorOwnerTeam"`).
        team_table: String,
        /// Their column naming the record they own (`"monitorId"`).
        fk_column: String,
    },
    /// The row carries no labels (`QueryHelper.noEntitiesInManyToMany`).
    CarriesNoLabels {
        /// The table its labels are kept in (`"ServiceLabel"`).
        join_table: String,
        /// Its column naming the row (`"serviceId"`).
        source_fk: String,
    },
    /// The row's `column` names no record of `table` that meets `condition` - an empty key
    /// among them, which names none (`QueryHelper.namesNoRecordWhere`). A key naming a record of
    /// another kind names none of these.
    NamesNoRecordWhere {
        /// The row's key (`"serviceId"`).
        column: String,
        /// The table of the records it may name (`"Service"`).
        table: String,
        /// What such a record meets to leave the row out, on the record.
        condition: Box<AudienceCondition>,
    },
    /// The row is on no record of `table` that meets `condition`, by the table that lists what
    /// it is on.
    IsOnNoRecordWhere {
        /// The list (`"AnnouncementStatusPage"`).
        join_table: String,
        /// Its column naming the row (`"announcementId"`).
        source_fk: String,
        /// Its column naming the record (`"statusPageId"`).
        target_fk: String,
        /// The table of the records (`"StatusPage"`).
        table: String,
        /// What such a record meets to leave the row out, on the record.
        condition: Box<AudienceCondition>,
    },
    /// The row's `column` names no deleted resource that `kinds` set apart
    /// ([`crate::deleted_resource_limits`]).
    NamesNoDeletedSetApart {
        /// The row's key (`"primaryEntityId"`).
        column: String,
        /// The kinds set apart by an owner, and those by a label.
        kinds: SetApartKinds,
    },
    /// The row's `column` holds one of `values`: a kind that is known. FALSE for none.
    SaysOneOf {
        /// The column (`"resourceType"`).
        column: String,
        /// The values.
        values: Vec<String>,
    },
    /// The row's `column` is one of `ids` (`QueryHelper.any`): its own id, for what the subject
    /// names; its project, for a record set apart in the audience's project. FALSE for none.
    ColumnIn {
        /// The column (`"_id"`, `"projectId"`).
        column: String,
        /// The ids.
        ids: Vec<Uuid>,
    },
    /// Not the condition (`QueryHelper.notCondition`).
    Not(Box<AudienceCondition>),
    /// Every one of them (`QueryHelper.allOfConditions`): TRUE for none.
    All(Vec<AudienceCondition>),
    /// At least one of them (`QueryHelper.anyOfConditions`): FALSE for none.
    Any(Vec<AudienceCondition>),
}

impl AudienceCondition {
    /// The condition as a parameterized SQL boolean expression on the row `alias` names.
    pub fn compile(&self, alias: &str, binder: &mut ParamBinder) -> Result<String, DbError> {
        match self {
            Self::FlagOff { column } => {
                let column = quote_ident(column)?;
                Ok(format!(
                    "({alias}.{column} IS NULL OR {alias}.{column} = FALSE)"
                ))
            }
            Self::OwnedByNobody {
                user_table,
                team_table,
                fk_column,
            } => {
                let fk = quote_ident(fk_column)?;
                let mut none = Vec::with_capacity(2);
                for table in [user_table, team_table] {
                    let table = quote_ident(table)?;
                    let owner = binder.next_alias("ao");
                    none.push(format!(
                        "NOT EXISTS (SELECT 1 FROM {table} {owner} WHERE {owner}.{fk} = {alias}.\"_id\" AND {owner}.\"deletedAt\" IS NULL)"
                    ));
                }
                Ok(format!("({})", none.join(" AND ")))
            }
            Self::CarriesNoLabels {
                join_table,
                source_fk,
            } => {
                let (join_table, source_fk) = (quote_ident(join_table)?, quote_ident(source_fk)?);
                let link = binder.next_alias("al");
                Ok(format!(
                    "NOT EXISTS (SELECT 1 FROM {join_table} {link} WHERE {link}.{source_fk} = {alias}.\"_id\")"
                ))
            }
            Self::NamesNoRecordWhere {
                column,
                table,
                condition,
            } => {
                let named = format!("{alias}.{}", quote_ident(column)?);
                let table = quote_ident(table)?;
                let record = binder.next_alias("ar");
                let condition = condition.compile(&record, binder)?;
                Ok(format!(
                    "({named} IS NULL OR NOT EXISTS (SELECT 1 FROM {table} {record} WHERE {record}.\"_id\" = {named} AND {condition}))"
                ))
            }
            Self::IsOnNoRecordWhere {
                join_table,
                source_fk,
                target_fk,
                table,
                condition,
            } => {
                let (join_table, source_fk) = (quote_ident(join_table)?, quote_ident(source_fk)?);
                let (table, target_fk) = (quote_ident(table)?, quote_ident(target_fk)?);
                let (link, record) = (binder.next_alias("al"), binder.next_alias("ar"));
                let condition = condition.compile(&record, binder)?;
                Ok(format!(
                    "NOT EXISTS (SELECT 1 FROM {join_table} {link} JOIN {table} {record} ON {record}.\"_id\" = {link}.{target_fk} WHERE {link}.{source_fk} = {alias}.\"_id\" AND {condition})"
                ))
            }
            Self::NamesNoDeletedSetApart { column, kinds } => {
                let named = format!("{alias}.{}", quote_ident(column)?);
                let resource = binder.next_alias("ad");
                let is_set_apart = kinds.condition(&resource, binder);
                Ok(format!(
                    "({named} IS NULL OR NOT EXISTS (SELECT 1 FROM \"ou_deleted_resources\" {resource} WHERE {resource}.\"resource_id\" = {named} AND {is_set_apart}))"
                ))
            }
            Self::SaysOneOf { column, values } => {
                if values.is_empty() {
                    return Ok("FALSE".to_string());
                }
                let column = quote_ident(column)?;
                let values = binder.push(SqlParam::TextArray(values.clone()));
                Ok(format!(
                    "({alias}.{column} IS NOT NULL AND {alias}.{column} = ANY({values}::text[]))"
                ))
            }
            Self::ColumnIn { column, ids } => {
                if ids.is_empty() {
                    return Ok("FALSE".to_string());
                }
                let column = quote_ident(column)?;
                let ids = binder.push(SqlParam::UuidArray(ids.clone()));
                Ok(format!(
                    "({alias}.{column} IS NOT NULL AND {alias}.{column} = ANY({ids}::uuid[]))"
                ))
            }
            Self::Not(inner) => Ok(format!("(NOT {})", inner.compile(alias, binder)?)),
            Self::All(items) => {
                if items.is_empty() {
                    return Ok("TRUE".to_string());
                }
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    parts.push(item.compile(alias, binder)?);
                }
                Ok(format!("({})", parts.join(" AND ")))
            }
            Self::Any(items) => {
                if items.is_empty() {
                    return Ok("FALSE".to_string());
                }
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    parts.push(item.compile(alias, binder)?);
                }
                Ok(format!("({})", parts.join(" OR ")))
            }
        }
    }
}

/// A model's name, as the owner table registry and [`ReadAudience::named`] key it
/// (`getKindName`).
pub fn kind_name(table: &PgTableDescriptor) -> &'static str {
    table.class_name
}

/// Whether a kind's private records are read by their owners alone (`isPrivateKind`).
pub fn is_private_kind(table: &PgTableDescriptor) -> bool {
    PRIVATE_KINDS.contains(&kind_name(table)) && find_column(table, PRIVATE_COLUMN).is_some()
}

/// Whether records of the model can be set apart by their own owners, labels or privacy: a kind,
/// which a record read through others can name (`isKind`).
pub fn is_kind(table: &PgTableDescriptor) -> bool {
    OwnerTableRegistry::has_owner_tables(table.table_name)
        || table.access_control_column.is_some()
        || is_private_kind(table)
}

/// The owner tables of a kind with owners of its own.
fn owner_tables(table: &PgTableDescriptor) -> Option<OwnerTableEntry> {
    OwnerTableRegistry::get(table.table_name)
}

/// The table a kind's labels are kept in, and its column naming the record
/// (`getLabelsJoinTable`); `None` for a kind with no labels.
pub fn labels_join_table(table: &PgTableDescriptor) -> Option<(String, String)> {
    table.access_control_column?;
    label_join_of(table).map(|(join_table, source_fk, _)| (join_table, source_fk))
}

/// Whether one of `permissions` reads the model (`isReadWithAnyOf`): one of its read permissions
/// (a role that grants them is one of them: Project Member, Viewer), or the wildcard an
/// operational resource's read accepts.
pub fn is_read_with_any_of(table: &PgTableDescriptor, permissions: &[String]) -> bool {
    if permissions.is_empty() {
        return false;
    }
    RbacEngine::table_permissions(table, DatabaseRequestType::Read)
        .iter()
        .copied()
        .chain(operational_wildcard_for(table, DatabaseRequestType::Read))
        .any(|reading| permissions.iter().any(|held| held == reading))
}

/// The keys of a record read through others, each with the kinds it can name (`getReferences`):
/// the records the label rule weighs it by, and the one it takes its owners from. A model with
/// labels of its own is weighed by them alone; a model with owners of its own is owned by them
/// alone.
pub fn references(
    table: &PgTableDescriptor,
) -> Vec<(&'static str, Vec<&'static PgTableDescriptor>)> {
    let mut found: Vec<(&'static str, Vec<&'static PgTableDescriptor>)> = Vec::new();
    let mut add = |column: &'static str, kind: Option<&'static PgTableDescriptor>| {
        let Some(kind) = kind.filter(|kind| is_kind(kind)) else {
            return;
        };
        match found.iter_mut().find(|(named, _)| *named == column) {
            Some((_, kinds)) => {
                if !kinds
                    .iter()
                    .any(|known| known.table_name == kind.table_name)
                {
                    kinds.push(kind);
                }
            }
            None => found.push((column, vec![kind])),
        }
    };
    if table.access_control_column.is_none() {
        for reference in labelled_references(table)
            .iter()
            .filter(|reference| !reference.of_any_kind)
        {
            for kind in &reference.tables {
                add(reference.column, find_table(kind));
            }
        }
    }
    if !OwnerTableRegistry::has_owner_tables(table.table_name) {
        if let Some(model) = owned_through(table.table_name).filter(|model| !model.is_list) {
            for key in model.keys() {
                for kind in model.kinds_named_by(key) {
                    add(key, find_table(kind));
                }
            }
        }
    }
    found
}

/// The keys of a model without labels of its own whose names say nothing of what they name (a
/// resource id several kinds share): each may name a record of any kind (`anyKindColumns`).
fn any_kind_columns(table: &PgTableDescriptor) -> Vec<&'static str> {
    if table.access_control_column.is_some() {
        return Vec::new();
    }
    labelled_references(table)
        .iter()
        .filter(|reference| reference.of_any_kind)
        .map(|reference| reference.column)
        .collect()
}

/// Every kind a key of any kind may name a record of that can be left out: every model that
/// carries labels, the private kinds among them.
fn every_kind() -> Vec<&'static PgTableDescriptor> {
    pg_tables()
        .iter()
        .filter(|table| table.access_control_column.is_some() || is_private_kind(table))
        .collect()
}

/// The ids of `named` that are ids, each once, lower case.
fn uuids(named: &[String]) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = Vec::new();
    for id in named {
        if let Ok(id) = Uuid::parse_str(id.trim()) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

impl ReadAudience {
    /// An audience of `project_id` that nobody narrows and the subject names nothing of: what
    /// every reader of the project reads.
    pub fn of_project(project_id: Uuid) -> Self {
        Self {
            project_id,
            ..Self::default()
        }
    }

    /// The props a run reads with for its audience (`getReadProps`): as OneUptime, held to the
    /// audience's project, which the model layer adds to every query of a model with a project
    /// column, and narrowed by the audience: every read, count and aggregate made with them takes
    /// [`Self::conditions`] (`RbacEngine::check_query_permissions`).
    pub fn read_props(&self) -> InteractionProps {
        let mut props = InteractionProps::root();
        props.tenant_id = Some(self.project_id.to_string());
        props.read_audience = Some(Box::new(self.clone()));
        props
    }

    /// Whether no team, custom role or API key of the project reads anything only by owner or
    /// label (`narrowsNobody`): every kind is read whole, and only private records are left out.
    pub fn narrows_nobody(&self) -> bool {
        self.owned_only_permissions.is_empty() && self.labelled_permissions.is_empty()
    }

    /// Whether some team, custom role or API key reads this kind only by owner
    /// (`isNarrowedByOwners`): a permission that reads it held scoped to Owned, on a kind the
    /// Owned scope narrows reads of (not one other records are set up with: a probe, a
    /// template, an on-call schedule).
    pub fn is_narrowed_by_owners(&self, table: &PgTableDescriptor) -> bool {
        OwnerTableRegistry::has_owner_tables(table.table_name)
            && !leaves_reads_alone(table.table_name)
            && is_read_with_any_of(table, &self.owned_only_permissions)
    }

    /// Whether some team, custom role or API key reads this kind only for some labels, or is
    /// blocked from it for some (`isNarrowedByLabels`).
    pub fn is_narrowed_by_labels(&self, table: &PgTableDescriptor) -> bool {
        table.access_control_column.is_some()
            && is_read_with_any_of(table, &self.labelled_permissions)
    }

    /// Whether an owner sets a record of the kind apart from somebody who reads it `through`
    /// another record, or as itself.
    fn is_set_apart_by_owners(&self, table: &PgTableDescriptor, through: NarrowedThrough) -> bool {
        self.is_narrowed_by_owners(table)
            || (through.owners
                && OwnerTableRegistry::has_owner_tables(table.table_name)
                && !leaves_reads_alone(table.table_name))
    }

    /// Whether a label does.
    fn is_set_apart_by_labels(&self, table: &PgTableDescriptor, through: NarrowedThrough) -> bool {
        self.is_narrowed_by_labels(table)
            || (through.labels && table.access_control_column.is_some())
    }

    /// Of `kinds`, those whose resources stay set apart from somebody once they are deleted.
    pub(crate) fn kinds_set_apart_when_deleted(
        &self,
        kinds: &[&'static PgTableDescriptor],
        through: NarrowedThrough,
    ) -> SetApartKinds {
        let kinds = || kinds.iter().filter(|kind| has_telemetry(kind.table_name));
        SetApartKinds {
            by_owner: kinds()
                .filter(|kind| self.is_set_apart_by_owners(kind, through))
                .map(|kind| kind.table_name)
                .collect(),
            by_label: kinds()
                .filter(|kind| self.is_set_apart_by_labels(kind, through))
                .map(|kind| kind.table_name)
                .collect(),
        }
    }

    /// The records of a kind the subject names itself, by id, lower case (`getNamedIds`).
    pub fn named_ids(&self, table: &PgTableDescriptor) -> &[String] {
        self.named
            .get(kind_name(table))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Whether the subject names this record itself (`isNamed`).
    pub fn is_named(&self, table: &PgTableDescriptor, id: &str) -> bool {
        let id = id.trim().to_lowercase();
        self.named_ids(table).contains(&id)
    }

    /// THE RECORDS OF A MODEL THE AUDIENCE READS, as one condition on the row (`getKeptCondition`):
    /// not private; owned by nobody, where some read of the model is limited to owners; carrying
    /// no label, where some read of it is limited to or blocked from labels; and - with
    /// `follow_references` - naming no record the audience leaves out, of the kinds the label rule
    /// weighs a model without labels of its own by and of the one it takes its owners from. Or
    /// named by the subject. `None` when it reads every record of the model.
    ///
    /// `through`: the permissions of a record read through this one narrow it by owners or labels
    /// themselves. The records named inside a reference are weighed by their own owners, labels
    /// and privacy only, never their own references in turn: what the label rule follows, one
    /// record further than the one read - and past each record without labels that the row follows
    /// ([`followed_references`]).
    pub fn kept_condition(
        &self,
        table: &PgTableDescriptor,
        through: NarrowedThrough,
        follow_references: bool,
    ) -> Option<AudienceCondition> {
        let parts = if follow_references {
            let own = self.narrowed_through(table);
            self.reference_parts(table, own, followed_references(table))
        } else {
            Vec::new()
        };
        self.kept_with(table, through, parts)
    }

    /// [`Self::kept_condition`], of the `parts` that weigh a record by what it names and of those
    /// that weigh it by itself.
    fn kept_with(
        &self,
        table: &PgTableDescriptor,
        through: NarrowedThrough,
        mut parts: Vec<AudienceCondition>,
    ) -> Option<AudienceCondition> {
        if is_private_kind(table) {
            parts.push(AudienceCondition::FlagOff {
                column: PRIVATE_COLUMN.to_string(),
            });
        }
        if let Some(owners) = owner_tables(table) {
            if self.is_set_apart_by_owners(table, through) {
                parts.push(AudienceCondition::OwnedByNobody {
                    user_table: owners.owner_user_table.to_string(),
                    team_table: owners.owner_team_table.to_string(),
                    fk_column: owners.fk_column.to_string(),
                });
            }
        }
        if let Some((join_table, source_fk)) = labels_join_table(table) {
            if self.is_set_apart_by_labels(table, through) {
                parts.push(AudienceCondition::CarriesNoLabels {
                    join_table,
                    source_fk,
                });
            }
        }
        if parts.is_empty() {
            return None;
        }
        let kept = AudienceCondition::All(parts);
        let named = uuids(self.named_ids(table));
        if named.is_empty() {
            return Some(kept);
        }
        Some(AudienceCondition::Any(vec![
            kept,
            AudienceCondition::ColumnIn {
                column: "_id".to_string(),
                ids: named,
            },
        ]))
    }

    /// THE RECORDS OF A KIND THE AUDIENCE LEAVES OUT, in its project, as a condition on the record
    /// (`getSetApartCondition`): the kept condition's records turned around. `None` when it leaves
    /// out none.
    pub fn set_apart_condition(
        &self,
        table: &PgTableDescriptor,
        through: NarrowedThrough,
    ) -> Option<AudienceCondition> {
        let kept = self.kept_condition(table, through, false)?;
        Some(self.left_out(table, kept))
    }

    /// The records of `table` in the audience's project that `kept` does not keep.
    fn left_out(&self, table: &PgTableDescriptor, kept: AudienceCondition) -> AudienceCondition {
        let mut parts = Vec::with_capacity(2);
        if let Some(tenant) = table.tenant_column {
            parts.push(AudienceCondition::ColumnIn {
                column: tenant.to_string(),
                ids: vec![self.project_id],
            });
        }
        parts.push(AudienceCondition::Not(Box::new(kept)));
        AudienceCondition::All(parts)
    }

    /// THE CONDITIONS A READ OF A MODEL TAKES FOR THE AUDIENCE (`getConditions`): the one that
    /// keeps the records it reads, references followed, and of OneUptime AI's runs the one that
    /// follows what they are for. Empty when the read keeps every row.
    pub fn conditions(&self, table: &PgTableDescriptor) -> Vec<ScopePredicate> {
        self.kept_condition(table, NarrowedThrough::default(), true)
            .map(ScopePredicate::ReadAudience)
            .into_iter()
            .chain(ai_run_privacy::condition_for_audience(self, table))
            .collect()
    }

    /// How a read of a model weighs the records it names beside their own kind's permissions.
    pub(crate) fn narrowed_through(&self, table: &PgTableDescriptor) -> NarrowedThrough {
        NarrowedThrough {
            owners: is_read_with_any_of(table, &self.owned_only_permissions),
            labels: is_read_with_any_of(table, &self.labelled_permissions),
        }
    }

    /// The parts of a model's condition that weigh it by the records it names, each on the key
    /// naming them (`getReferenceParts`): the key names no record of its kinds the audience
    /// leaves out, or none at all. A key that can name a record of any kind is weighed against
    /// every kind that leaves records out. A permission of the model's own held only by owner or
    /// label weighs those records by their owners or labels too (`through`). Where any of this
    /// weighs a row that is to say what it is about, one that says nothing is left out
    /// ([`crate::owned_scope::SaysKind`]). The records of `followed` are weighed by what they
    /// name as well ([`Self::follows_none_left_out`]).
    fn reference_parts(
        &self,
        table: &PgTableDescriptor,
        through: NarrowedThrough,
        followed: &[FollowedReference],
    ) -> Vec<AudienceCondition> {
        let mut parts: Vec<AudienceCondition> = Vec::new();
        let mut weigh = |column: &'static str, kinds: &[&'static PgTableDescriptor]| {
            parts.extend(self.names_none_left_out(column, kinds, through));
            if deleted_resource_limits::can_name_deleted(table, column) {
                parts.extend(self.names_none_deleted(column, kinds, through));
            }
        };
        for (column, mut kinds) in references(table) {
            kinds.retain(|kind| {
                let is_followed = |followed: &FollowedReference| {
                    followed.column == column && followed.table.table_name == kind.table_name
                };
                !followed.iter().any(is_followed)
            });
            weigh(column, &kinds);
        }
        let any_kind = any_kind_columns(table);
        if !any_kind.is_empty() {
            let kinds = every_kind();
            for column in any_kind {
                weigh(column, &kinds);
            }
        }
        let says_kind = owned_through(table.table_name)
            .filter(|_| !parts.is_empty())
            .and_then(|model| Some((model, model.says_kind?)));
        parts.extend(says_kind.map(|(model, says)| AudienceCondition::SaysOneOf {
            column: says.column.to_string(),
            values: model.kinds().map(ToString::to_string).collect(),
        }));
        parts.extend(
            followed
                .iter()
                .filter_map(|followed| self.follows_none_left_out(followed, through)),
        );
        parts.extend(self.on_none_left_out(table, through));
        parts
    }

    /// The row is on no record the audience leaves out - an announcement, on its status pages - and
    /// was on none a label sets apart that is deleted ([`crate::deleted_resource_limits`]). Empty
    /// when it leaves out none of them.
    fn on_none_left_out(
        &self,
        table: &PgTableDescriptor,
        through: NarrowedThrough,
    ) -> Vec<AudienceCondition> {
        let Some((list, _)) = labelled_parent_list(table) else {
            return Vec::new();
        };
        let Some(listed) = find_table(&list.parent_table) else {
            return Vec::new();
        };
        let on_none = self.set_apart_condition(listed, through).map(|set_apart| {
            AudienceCondition::IsOnNoRecordWhere {
                join_table: list.join_table,
                source_fk: list.child_fk,
                target_fk: list.parent_fk,
                table: list.parent_table,
                condition: Box::new(set_apart),
            }
        });
        let was_on_none = self.is_set_apart_by_labels(listed, through).then(|| {
            AudienceCondition::NamesNoDeletedSetApart {
                column: "_id".to_string(),
                kinds: SetApartKinds {
                    by_owner: Vec::new(),
                    by_label: vec![table.table_name],
                },
            }
        });
        on_none.into_iter().chain(was_on_none).collect()
    }

    /// The row's key names no record without labels that the audience leaves out, by its owners or
    /// by a record it names in its turn ([`followed_references`]); `None` when it leaves out none.
    /// It reads that record by its own permissions too, as it does the rows that follow it.
    fn follows_none_left_out(
        &self,
        followed: &FollowedReference,
        through: NarrowedThrough,
    ) -> Option<AudienceCondition> {
        let own = self.narrowed_through(followed.table);
        let through = NarrowedThrough {
            owners: through.owners || own.owners,
            labels: through.labels || own.labels,
        };
        let parts = self.reference_parts(followed.table, through, &followed.through);
        let kept = self.kept_with(followed.table, through, parts)?;
        Some(AudienceCondition::NamesNoRecordWhere {
            column: followed.column.to_string(),
            table: followed.table.table_name.to_string(),
            condition: Box::new(self.left_out(followed.table, kept)),
        })
    }

    /// The row's `column` names no record left out of any of `kinds`
    /// (`getNamesNoneLeftOutCondition`): one condition per kind that leaves records out, all of
    /// them met. `None` when none does.
    fn names_none_left_out(
        &self,
        column: &str,
        kinds: &[&'static PgTableDescriptor],
        through: NarrowedThrough,
    ) -> Option<AudienceCondition> {
        let parts: Vec<AudienceCondition> = kinds
            .iter()
            .filter_map(|kind| {
                self.set_apart_condition(kind, through).map(|set_apart| {
                    AudienceCondition::NamesNoRecordWhere {
                        column: column.to_string(),
                        table: kind.table_name.to_string(),
                        condition: Box::new(set_apart),
                    }
                })
            })
            .collect();
        (!parts.is_empty()).then_some(AudienceCondition::All(parts))
    }

    /// The row's `column` names no deleted resource of `kinds` that is set apart, or one the
    /// subject names itself. `None` when none is set apart.
    fn names_none_deleted(
        &self,
        column: &str,
        kinds: &[&'static PgTableDescriptor],
        through: NarrowedThrough,
    ) -> Option<AudienceCondition> {
        let set_apart = self.kinds_set_apart_when_deleted(kinds, through);
        if set_apart.is_empty() {
            return None;
        }
        let kept = AudienceCondition::NamesNoDeletedSetApart {
            column: column.to_string(),
            kinds: set_apart,
        };
        let named: Vec<Uuid> = kinds
            .iter()
            .flat_map(|kind| uuids(self.named_ids(kind)))
            .collect();
        if named.is_empty() {
            return Some(kept);
        }
        Some(AudienceCondition::Any(vec![
            kept,
            AudienceCondition::ColumnIn {
                column: column.to_string(),
                ids: named,
            },
        ]))
    }

    /// WHOSE TELEMETRY THE AUDIENCE READS (`getTelemetryScope`): every resource's, less those set
    /// apart. A telemetry row belongs to the resource its key names, so a resource left out takes
    /// its logs, spans, metrics, exceptions and profiles with it.
    pub fn telemetry_blocked_ids(&self) -> Vec<String> {
        self.telemetry_blocked_ids
            .iter()
            .map(|id| id.to_lowercase())
            .collect()
    }

    /// A read for the audience of the rows `query` matches (`findBy` with `getReadProps`).
    pub fn find_by(&self, query: Map<String, Value>) -> FindBy {
        FindBy::new(query, self.read_props())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
        find_table(name).ok_or_else(|| format!("no table {name}"))
    }

    fn compiled(condition: &AudienceCondition) -> Result<(String, Vec<SqlParam>), DbError> {
        let mut binder = ParamBinder::new();
        let sql = condition.compile("t", &mut binder)?;
        Ok((sql, binder.into_params()))
    }

    fn project() -> Uuid {
        Uuid::from_u128(0x5e2a_0000_0000_4000_8000_0000_0000_0001)
    }

    /// A project that narrows nobody reads every kind whole: only private records are left out,
    /// and the records read through them.
    #[test]
    fn nobody_narrowed_leaves_out_private_records_alone() -> Result<(), String> {
        let audience = ReadAudience::of_project(project());
        assert!(audience.narrows_nobody());
        assert!(audience.conditions(table("Service")?).is_empty());
        assert!(audience.conditions(table("Monitor")?).is_empty());
        assert_eq!(
            audience.kept_condition(table("Incident")?, NarrowedThrough::default(), false),
            Some(AudienceCondition::All(vec![AudienceCondition::FlagOff {
                column: "isPrivate".to_string()
            }]))
        );
        // A note is read through its incident: a private incident takes it with it.
        let note = audience.conditions(table("IncidentInternalNote")?);
        assert_eq!(note.len(), 1, "{note:?}");
        let ScopePredicate::ReadAudience(AudienceCondition::All(parts)) = &note[0] else {
            return Err(format!("{note:?}"));
        };
        assert!(parts.iter().any(|part| matches!(
            part,
            AudienceCondition::All(names) if names.iter().any(|named| matches!(
                named,
                AudienceCondition::NamesNoRecordWhere { column, table, .. }
                    if column == "incidentId" && table == "Incident"
            ))
        )));
        Ok(())
    }

    /// A kind some role reads only by label: none that carries a label, the named excepted; a
    /// team note is read through its service.
    #[test]
    fn a_kind_read_by_label_keeps_what_carries_none() -> Result<(), String> {
        let audience = ReadAudience {
            project_id: project(),
            labelled_permissions: vec!["ProjectMember".to_string()],
            named: BTreeMap::from([(
                "Service".to_string(),
                vec!["5e2a0000-0000-4000-8000-0000000000b1".to_string()],
            )]),
            ..ReadAudience::default()
        };
        let service = table("Service")?;
        assert!(audience.is_narrowed_by_labels(service));
        assert!(!audience.is_narrowed_by_owners(service));
        let kept = audience
            .kept_condition(service, NarrowedThrough::default(), false)
            .ok_or("kept")?;
        let (sql, params) = compiled(&kept).map_err(|error| error.to_string())?;
        assert!(
            sql.contains("NOT EXISTS (SELECT 1 FROM \"ServiceLabel\""),
            "{sql}"
        );
        assert!(sql.contains("t.\"_id\" = ANY($1::uuid[])"), "{sql}");
        assert_eq!(params.len(), 1);
        let note = audience.conditions(table("ServiceAINote")?);
        let ScopePredicate::ReadAudience(note) = note.first().ok_or("note")? else {
            return Err("not an audience condition".to_string());
        };
        let (sql, _) = compiled(note).map_err(|error| error.to_string())?;
        assert!(
            sql.contains("(t.\"serviceId\" IS NULL OR NOT EXISTS (SELECT 1 FROM \"Service\""),
            "{sql}"
        );
        Ok(())
    }

    /// An AI insight is weighed by what it is about, and left out where it does not say what that is
    /// as soon as anything it may be about is set apart (#18911).
    #[test]
    fn an_insight_is_weighed_by_what_it_is_about() -> Result<(), Box<dyn std::error::Error>> {
        let insights = table("AIInsight")?;
        let whole = ReadAudience::of_project(project());
        assert!(whole.conditions(insights).is_empty());

        let audience = ReadAudience {
            labelled_permissions: vec!["ReadHost".to_string()],
            ..whole
        };
        let conditions = audience.conditions(insights);
        let [ScopePredicate::ReadAudience(condition)] = &conditions[..] else {
            return Err(format!("{conditions:?}").into());
        };
        let (sql, params) = compiled(condition)?;
        assert!(
            sql.contains(r#"(t."resourceId" IS NULL OR NOT EXISTS (SELECT 1 FROM "Host""#),
            "{sql}"
        );
        let says = r#"(t."resourceType" IS NOT NULL AND t."resourceType" = ANY("#;
        assert!(sql.contains(says), "{sql}");
        let kinds = params.iter().find_map(|param| match param {
            SqlParam::TextArray(kinds) if kinds.iter().any(|kind| kind == "Project") => Some(kinds),
            _ => None,
        });
        assert_eq!(kinds.map(Vec::len), Some(25));
        Ok(())
    }

    /// A kind some role reads only by owner: none somebody owns. A kind the Owned scope leaves
    /// reads of alone is never narrowed by it.
    #[test]
    fn a_kind_read_by_owner_keeps_what_nobody_owns() -> Result<(), String> {
        let audience = ReadAudience {
            project_id: project(),
            owned_only_permissions: vec!["ProjectMember".to_string()],
            ..ReadAudience::default()
        };
        let incident = table("Incident")?;
        assert!(audience.is_narrowed_by_owners(incident));
        let kept = audience
            .kept_condition(incident, NarrowedThrough::default(), false)
            .ok_or("kept")?;
        let (sql, _) = compiled(&kept).map_err(|error| error.to_string())?;
        assert!(sql.contains("\"IncidentOwnerUser\""), "{sql}");
        assert!(sql.contains("\"IncidentOwnerTeam\""), "{sql}");
        assert!(sql.contains("(t.\"isPrivate\" IS NULL OR t.\"isPrivate\" = FALSE)"));
        for entry in OwnerTableRegistry::ALL
            .iter()
            .filter(|entry| entry.owned_scope_leaves_reads)
        {
            let kind = table(entry.table_name)?;
            assert!(
                !audience.is_narrowed_by_owners(kind),
                "{}",
                entry.table_name
            );
        }
        Ok(())
    }

    /// What is set apart is in the audience's project and not kept: the subject's own is kept.
    #[test]
    fn what_is_set_apart_is_the_project_s_records_not_kept() -> Result<(), String> {
        let audience = ReadAudience {
            project_id: project(),
            labelled_permissions: vec!["ReadService".to_string()],
            ..ReadAudience::default()
        };
        let set_apart = audience
            .set_apart_condition(table("Service")?, NarrowedThrough::default())
            .ok_or("set apart")?;
        let (sql, params) = compiled(&set_apart).map_err(|error| error.to_string())?;
        assert!(
            sql.starts_with(
                "((t.\"projectId\" IS NOT NULL AND t.\"projectId\" = ANY($1::uuid[])) AND (NOT"
            ),
            "{sql}"
        );
        assert_eq!(params, vec![SqlParam::UuidArray(vec![project()])]);
        assert!(audience
            .set_apart_condition(table("Monitor")?, NarrowedThrough::default())
            .is_none());
        Ok(())
    }

    /// A permission of a model's own held only by label weighs the records it is read through by
    /// their labels, whatever their kind's own permissions say.
    #[test]
    fn a_model_s_own_narrowing_weighs_what_it_is_read_through() -> Result<(), String> {
        let (note, service) = (table("ServiceAINote")?, table("Service")?);
        let service_reads = RbacEngine::table_permissions(service, DatabaseRequestType::Read);
        let own: Vec<String> = RbacEngine::table_permissions(note, DatabaseRequestType::Read)
            .iter()
            .filter(|permission| !service_reads.contains(permission))
            .map(|permission| (*permission).to_string())
            .collect();
        let Some(own) = own.first() else {
            // Every permission that reads a note reads its service: nothing to tell apart.
            return Ok(());
        };
        let audience = ReadAudience {
            project_id: project(),
            labelled_permissions: vec![own.clone()],
            ..ReadAudience::default()
        };
        assert!(!audience.is_narrowed_by_labels(service));
        let conditions = audience.conditions(note);
        let ScopePredicate::ReadAudience(condition) = conditions.first().ok_or("narrowed")? else {
            return Err("not an audience condition".to_string());
        };
        let (sql, _) = compiled(condition).map_err(|error| error.to_string())?;
        assert!(sql.contains("\"ServiceLabel\""), "{sql}");
        Ok(())
    }

    /// What is set apart stays so once it is deleted, in what names it by its id alone. A deleted
    /// resource the subject names itself is read.
    #[test]
    fn a_deleted_resource_stays_set_apart_in_what_still_names_it() -> Result<(), String> {
        let mut audience = ReadAudience {
            project_id: project(),
            owned_only_permissions: vec!["ProjectMember".to_string()],
            labelled_permissions: vec!["ReadHost".to_string()],
            ..ReadAudience::default()
        };
        let (exceptions, note) = (table("TelemetryException")?, table("ServiceAINote")?);
        let sql_of = |audience: &ReadAudience, table: &'static PgTableDescriptor| {
            let conditions = audience.conditions(table);
            let ScopePredicate::ReadAudience(condition) = conditions.first().ok_or("none")? else {
                return Err("not an audience condition".to_string());
            };
            compiled(condition).map_err(|error| error.to_string())
        };
        let (sql, params) = sql_of(&audience, exceptions)?;
        assert!(sql.contains("\"ou_deleted_resources\""), "{sql}");
        let kinds = |wanted: &str| {
            params.iter().any(|param| {
                matches!(param, SqlParam::TextArray(kinds) if kinds.iter().any(|kind| kind == wanted))
            })
        };
        assert!(kinds("Service") && kinds("Host") && !kinds("Incident"));
        let named = "5e2a0000-0000-4000-8000-0000000000b2";
        assert!(!sql.contains("t.\"primaryEntityId\" = ANY("), "{sql}");
        // A note goes with its service.
        let (sql, _) = sql_of(&audience, note)?;
        assert!(!sql.contains("\"ou_deleted_resources\""), "{sql}");

        audience.named = BTreeMap::from([("Service".to_string(), vec![named.to_string()])]);
        let (sql, _) = sql_of(&audience, exceptions)?;
        assert!(sql.contains("t.\"primaryEntityId\" = ANY("), "{sql}");
        Ok(())
    }

    /// Every condition is TRUE or FALSE, so the one turned around reads what the other leaves.
    #[test]
    fn conditions_compile_and_none_is_null() -> Result<(), DbError> {
        let (sql, _) = compiled(&AudienceCondition::All(Vec::new()))?;
        assert_eq!(sql, "TRUE");
        let (sql, _) = compiled(&AudienceCondition::Any(Vec::new()))?;
        assert_eq!(sql, "FALSE");
        let (sql, _) = compiled(&AudienceCondition::ColumnIn {
            column: "_id".to_string(),
            ids: Vec::new(),
        })?;
        assert_eq!(sql, "FALSE");
        let (sql, _) = compiled(&AudienceCondition::Not(Box::new(
            AudienceCondition::FlagOff {
                column: "isPrivate".to_string(),
            },
        )))?;
        assert_eq!(
            sql,
            "(NOT (t.\"isPrivate\" IS NULL OR t.\"isPrivate\" = FALSE))"
        );
        Ok(())
    }

    /// The kinds: what has owners, labels or private records of its own.
    #[test]
    fn kinds_are_what_owners_labels_or_privacy_set_apart() -> Result<(), String> {
        for name in ["Incident", "Alert", "Service", "Monitor", "IncidentEpisode"] {
            assert!(is_kind(table(name)?), "{name}");
        }
        for name in ["IncidentState", "ServiceAINote", "AIRun"] {
            assert!(!is_kind(table(name)?), "{name}");
        }
        assert!(is_private_kind(table("AlertEpisode")?));
        assert!(!is_private_kind(table("Monitor")?));
        // A key of any kind is weighed against every labelled kind.
        assert!(every_kind().len() >= PRIVATE_KINDS.len());
        Ok(())
    }

    /// What the permission layer holds `op` of `props` on `name` to, beside the project.
    fn narrowing(
        name: &str,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<Vec<ScopePredicate>, DbError> {
        let table = table(name).map_err(DbError::Database)?;
        let checked = RbacEngine::new().check_query_permissions(
            table,
            &Map::new(),
            None,
            None,
            props,
            op,
            None,
        )?;
        let mut branches = checked.branches.into_iter();
        let branch = branches
            .next()
            .ok_or_else(|| DbError::Database("no branch".to_string()))?;
        assert!(branches.next().is_none());
        assert_eq!(
            branch.query.get("projectId"),
            props.tenant_id.clone().map(Value::String).as_ref()
        );
        Ok(branch.scope_predicates)
    }

    /// The read for the audience is OneUptime's, held to the project, and every read of its props
    /// is narrowed by the kept condition: a find's, a count's, any other's. What the run writes is
    /// not, and neither is what OneUptime reads for nobody in particular.
    #[test]
    fn every_read_for_the_audience_is_one_of_one_project_and_narrowed() -> Result<(), DbError> {
        let audience = ReadAudience::of_project(project());
        let props = audience.find_by(Map::new()).props;
        assert!(props.is_root);
        assert_eq!(props.tenant_id, Some(project().to_string()));
        assert_eq!(props.audience(), Some(&audience));
        assert!(!props.reads_everything());

        let read = DatabaseRequestType::Read;
        assert_eq!(
            narrowing("Incident", &props, read)?,
            audience.conditions(table("Incident").map_err(DbError::Database)?)
        );
        assert_eq!(narrowing("Incident", &props, read)?.len(), 1);
        assert!(narrowing("Service", &props, read)?.is_empty());
        assert!(narrowing("Incident", &props, DatabaseRequestType::Update)?.is_empty());

        let mut oneuptime = InteractionProps::root();
        oneuptime.tenant_id = Some(project().to_string());
        assert!(oneuptime.reads_everything());
        assert!(narrowing("Incident", &oneuptime, read)?.is_empty());
        Ok(())
    }

    /// Only OneUptime's own reads have an audience, and it is kept when the props are written
    /// down for a job and read again.
    #[test]
    fn an_audience_is_never_a_person_s_and_is_kept_with_the_props() -> Result<(), String> {
        let audience = ReadAudience {
            labelled_permissions: vec!["ReadService".to_string()],
            ..ReadAudience::of_project(project())
        };
        let mut person = InteractionProps::for_user(
            "7a110000-0000-4000-8000-0000000000aa",
            Some(project().to_string()),
        );
        person.read_audience = Some(Box::new(audience.clone()));
        assert_eq!(person.audience(), None);

        let props = audience.read_props();
        let written = serde_json::to_value(&props).map_err(|error| error.to_string())?;
        let read: InteractionProps =
            serde_json::from_value(written).map_err(|error| error.to_string())?;
        assert_eq!(read, props);
        let everyone = serde_json::to_value(InteractionProps::root()).map_err(|e| e.to_string())?;
        assert!(everyone.get("readAudience").is_none());
        Ok(())
    }
}

//! What the reader may do on one incident, alert, episode or maintenance event and on its
//! parts (`GET /<record>/record-access/:recordId`; Node's `RecordAccessRoute`,
//! `RecordAccessBuilder`, `RecordAccessKinds` and `Types/RecordAccess/RecordAccess`, #10272).
//!
//! A record's page asks once, as it opens, and every lock on it reads the answer: what the
//! reader may do on the record and on its parts - its notes, its state changes, its roles, its
//! owners - each operation allowed, or refused with why.
//!
//! Nothing here decides who may do what. Each operation is asked of the checks the write runs,
//! without writing anything:
//!
//! - a change or a delete of the record: the checks an update or a delete of it by its id runs
//!   (`PgService::find_one_updatable_by_id`, `find_one_deletable_by_id`);
//! - a new part of it: the checks a create of a row naming it runs
//!   (`PgService::check_caller_may_create`);
//! - a change or a delete of a part: those of one of its rows - every row of a part names the
//!   record alone, and the rule weighs the record for each - or nothing, while the record has
//!   no row of that part to change.
//!
//! Only a refusal is explained, from the same permission rows the checks read and the record's
//! labels, owners and privacy. An explanation never turns a refusal into an allowance: whatever
//! it finds, the operation stays refused.

use crate::state::DomainError;
use ou_db_pg::rbac::{HeldPermissions, RbacEngine};
use ou_db_pg::record_privacy::kind_of;
use ou_db_pg::table_permission::{
    check_table_level_block_permissions, check_table_level_permissions,
    check_table_level_read_for_write, label_blocking_permissions, ModelPermissions,
};
use ou_db_pg::{
    find_table, narrows_records, operational_wildcard_for, owned_only_team_ids,
    DatabaseRequestType, DbError, InteractionProps, PermissionScope, PgRow, PgService,
    UserPermission,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// Node's refusal of a path that names no record (`RecordAccessRoute.parseRecordId`).
pub const RECORD_ID_REFUSAL: &str =
    "The record to ask about is not named by an ID. Ask again with the ID of the record.";

/// How many teams that own a record are read, for the private reason (`OWNER_TEAMS_READ`).
const OWNER_TEAMS_READ: u32 = 50;

/// The kinds of record whose pages ask (`RecordAccessKind`): each its own API's route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordAccessKind {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
    ScheduledMaintenance,
}

impl RecordAccessKind {
    /// Every kind, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::Incident,
        Self::Alert,
        Self::IncidentEpisode,
        Self::AlertEpisode,
        Self::ScheduledMaintenance,
    ];

    /// The kind as the answer names it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::AlertEpisode => "AlertEpisode",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    /// The record API's own path, under `/api`: `"/incident"`.
    pub const fn api_path(self) -> &'static str {
        match self {
            Self::Incident => "/incident",
            Self::Alert => "/alert",
            Self::IncidentEpisode => "/incident-episode",
            Self::AlertEpisode => "/alert-episode",
            Self::ScheduledMaintenance => "/scheduled-maintenance",
        }
    }

    /// The record's table, its owners' tables and its parts (`getRecordAccessKindSpec`).
    const fn spec(self) -> &'static KindSpec {
        match self {
            Self::Incident => &INCIDENT,
            Self::Alert => &ALERT,
            Self::IncidentEpisode => &INCIDENT_EPISODE,
            Self::AlertEpisode => &ALERT_EPISODE,
            Self::ScheduledMaintenance => &SCHEDULED_MAINTENANCE,
        }
    }

    /// The tables the answer is about, by name: the record's own first, then its parts
    /// (`RECORD_ACCESS_TABLES`).
    pub fn tables(self) -> Vec<&'static str> {
        let spec = self.spec();
        std::iter::once(spec.table)
            .chain(spec.parts.iter().map(|part| part.table))
            .collect()
    }
}

/// The writes the answer says something of (`RecordAccessOperation`). Reading the page is a
/// given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Create,
    Update,
    Delete,
}

impl Operation {
    /// The operation as the answer names it.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }

    const fn request(self) -> DatabaseRequestType {
        match self {
            Self::Create => DatabaseRequestType::Create,
            Self::Update => DatabaseRequestType::Update,
            Self::Delete => DatabaseRequestType::Delete,
        }
    }
}

/// What a part's pages offer: a new row, a change of a row, a row removed.
const ALL_OPERATIONS: &[Operation] = &[Operation::Create, Operation::Update, Operation::Delete];

/// An owner is added and removed, never changed.
const ADD_AND_REMOVE: &[Operation] = &[Operation::Create, Operation::Delete];

/// A table read through the record (`RecordAccessPart`): every row of it names the record by
/// one key, and names no other record a grant or a block could be limited to.
#[derive(Debug)]
struct Part {
    table: &'static str,
    /// The key a row names the record by: `"incidentId"`.
    record_key: &'static str,
    operations: &'static [Operation],
}

const fn part(
    table: &'static str,
    record_key: &'static str,
    operations: &'static [Operation],
) -> Part {
    Part {
        table,
        record_key,
        operations,
    }
}

/// A kind of record (`RecordAccessKindSpec`): its table, who owns it, and its parts. The record
/// is changed and deleted; it is not created from its page.
#[derive(Debug)]
struct KindSpec {
    table: &'static str,
    owner_user_table: &'static str,
    owner_team_table: &'static str,
    /// The key the owner rows name the record by.
    owner_key: &'static str,
    parts: &'static [Part],
}

const INCIDENT: KindSpec = KindSpec {
    table: "Incident",
    owner_user_table: "IncidentOwnerUser",
    owner_team_table: "IncidentOwnerTeam",
    owner_key: "incidentId",
    parts: &[
        part("IncidentStateTimeline", "incidentId", ALL_OPERATIONS),
        part("IncidentInternalNote", "incidentId", ALL_OPERATIONS),
        part("IncidentPublicNote", "incidentId", ALL_OPERATIONS),
        part("IncidentMember", "incidentId", ALL_OPERATIONS),
        part("IncidentOwnerUser", "incidentId", ADD_AND_REMOVE),
        part("IncidentOwnerTeam", "incidentId", ADD_AND_REMOVE),
        part("IncidentPostmortemActionItem", "incidentId", ALL_OPERATIONS),
        part("IncidentVideoCall", "incidentId", ALL_OPERATIONS),
    ],
};

const ALERT: KindSpec = KindSpec {
    table: "Alert",
    owner_user_table: "AlertOwnerUser",
    owner_team_table: "AlertOwnerTeam",
    owner_key: "alertId",
    parts: &[
        part("AlertStateTimeline", "alertId", ALL_OPERATIONS),
        part("AlertInternalNote", "alertId", ALL_OPERATIONS),
        part("AlertOwnerUser", "alertId", ADD_AND_REMOVE),
        part("AlertOwnerTeam", "alertId", ADD_AND_REMOVE),
        part("AlertVideoCall", "alertId", ALL_OPERATIONS),
    ],
};

const INCIDENT_EPISODE: KindSpec = KindSpec {
    table: "IncidentEpisode",
    owner_user_table: "IncidentEpisodeOwnerUser",
    owner_team_table: "IncidentEpisodeOwnerTeam",
    owner_key: "incidentEpisodeId",
    parts: &[
        part(
            "IncidentEpisodeStateTimeline",
            "incidentEpisodeId",
            ALL_OPERATIONS,
        ),
        part(
            "IncidentEpisodeInternalNote",
            "incidentEpisodeId",
            ALL_OPERATIONS,
        ),
        part(
            "IncidentEpisodePublicNote",
            "incidentEpisodeId",
            ALL_OPERATIONS,
        ),
        part(
            "IncidentEpisodeRoleMember",
            "incidentEpisodeId",
            ALL_OPERATIONS,
        ),
        part(
            "IncidentEpisodeOwnerUser",
            "incidentEpisodeId",
            ADD_AND_REMOVE,
        ),
        part(
            "IncidentEpisodeOwnerTeam",
            "incidentEpisodeId",
            ADD_AND_REMOVE,
        ),
    ],
};

const ALERT_EPISODE: KindSpec = KindSpec {
    table: "AlertEpisode",
    owner_user_table: "AlertEpisodeOwnerUser",
    owner_team_table: "AlertEpisodeOwnerTeam",
    owner_key: "alertEpisodeId",
    parts: &[
        part(
            "AlertEpisodeStateTimeline",
            "alertEpisodeId",
            ALL_OPERATIONS,
        ),
        part("AlertEpisodeInternalNote", "alertEpisodeId", ALL_OPERATIONS),
        part("AlertEpisodeOwnerUser", "alertEpisodeId", ADD_AND_REMOVE),
        part("AlertEpisodeOwnerTeam", "alertEpisodeId", ADD_AND_REMOVE),
    ],
};

const SCHEDULED_MAINTENANCE: KindSpec = KindSpec {
    table: "ScheduledMaintenance",
    owner_user_table: "ScheduledMaintenanceOwnerUser",
    owner_team_table: "ScheduledMaintenanceOwnerTeam",
    owner_key: "scheduledMaintenanceId",
    parts: &[
        part(
            "ScheduledMaintenanceStateTimeline",
            "scheduledMaintenanceId",
            ALL_OPERATIONS,
        ),
        part(
            "ScheduledMaintenanceInternalNote",
            "scheduledMaintenanceId",
            ALL_OPERATIONS,
        ),
        part(
            "ScheduledMaintenancePublicNote",
            "scheduledMaintenanceId",
            ALL_OPERATIONS,
        ),
        part(
            "ScheduledMaintenanceOwnerUser",
            "scheduledMaintenanceId",
            ADD_AND_REMOVE,
        ),
        part(
            "ScheduledMaintenanceOwnerTeam",
            "scheduledMaintenanceId",
            ADD_AND_REMOVE,
        ),
    ],
};

/// Why the server refuses an operation on this record (`RecordAccessRefusalReason`), which the
/// Dashboard says after the lock's first sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalReason {
    /// The reader holds no permission for it in the project, or a team's block with no labels
    /// takes it away: the same on every record.
    Permission,
    /// Their permission reaches only the records carrying some labels, and this one carries
    /// none of them.
    Labels,
    /// Only the records they or their teams own, and this is not one of them.
    Owned,
    /// Only the records carrying some labels and those they or their teams own, and this is
    /// neither.
    LabelsOrOwned,
    /// A team they are on blocks it on records carrying some labels, and this one carries one.
    BlockedLabels,
    /// The record is private, and changed only through the teams that own it and the people
    /// named as its owners, none of which allows it.
    Private,
    /// Refused on this record for another reason the rule weighs.
    Other,
}

impl RefusalReason {
    /// The reason as the answer names it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Permission => "Permission",
            Self::Labels => "Labels",
            Self::Owned => "Owned",
            Self::LabelsOrOwned => "LabelsOrOwned",
            Self::BlockedLabels => "BlockedLabels",
            Self::Private => "Private",
            Self::Other => "Other",
        }
    }
}

/// What the answer says of one operation (`RecordAccessVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allowed,
    Refused {
        reason: RefusalReason,
        /// By name, as the project wrote them. Empty for most reasons.
        label_names: Vec<String>,
        /// By name. Empty for every reason but `Private`.
        team_names: Vec<String>,
    },
}

impl Verdict {
    fn refused(reason: RefusalReason) -> Self {
        Self::Refused {
            reason,
            label_names: Vec::new(),
            team_names: Vec::new(),
        }
    }

    /// The verdict as the answer writes it (`RecordAccess.toJSON`).
    pub fn to_json(&self) -> Value {
        match self {
            Self::Allowed => json!({ "isAllowed": true, "refusal": null }),
            Self::Refused {
                reason,
                label_names,
                team_names,
            } => json!({
                "isAllowed": false,
                "refusal": {
                    "reason": reason.name(),
                    "labelNames": label_names,
                    "teamNames": team_names,
                },
            }),
        }
    }
}

/// The record's id as a path names it (`RecordAccessRoute.parseRecordId`): the text, trimmed as
/// JavaScript trims it, when it is an id, with the id it names.
pub fn parse_record_id(raw: &str) -> Result<(Uuid, String), DomainError> {
    let text = js_trim(raw);
    match Uuid::parse_str(text) {
        Ok(id) if crate::incidents_api::is_uuid_text(text) => Ok((id, text.to_string())),
        _ => Err(DomainError::BadData(RECORD_ID_REFUSAL.to_string())),
    }
}

/// JavaScript's `trim()`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace()))
}

/// The answer to `GET /<kind>/record-access/:recordId` for `record_id` (as the path named it,
/// `record_id_text`) and the reader `props`: `{ kind, recordId, tables }`, each table's
/// operations allowed or refused with why. A record the reader may not read is answered as
/// missing, as its own GET answers it.
pub async fn build_record_access(
    service: &PgService,
    kind: RecordAccessKind,
    record_id: Uuid,
    record_id_text: &str,
    props: &InteractionProps,
) -> Result<Value, DomainError> {
    let spec = kind.spec();
    let record_table = table_of(spec.table)?;

    // Read as the reader, by the rule every page's read follows: a private one they do not
    // see is missing too.
    let record = service
        .find_one_by_id(record_table, record_id, Some(&id_select()), props)
        .await?;
    if record.is_none() {
        return Err(DomainError::NotFound(format!(
            "{} not found.",
            record_table.singular_name
        )));
    }

    let mut builder = Builder {
        service,
        spec,
        record_table,
        record_id,
        props,
        facts: None,
    };
    let mut tables = Map::new();

    let mut record_verdicts = Vec::new();
    for op in [Operation::Update, Operation::Delete] {
        if let Some(verdict) = builder
            .decide(record_table, op, Ask::ById(record_id))
            .await?
        {
            record_verdicts.push((op, verdict));
        }
    }
    tables.insert(spec.table.to_string(), verdicts_json(&record_verdicts));

    for part in spec.parts {
        let part_table = table_of(part.table)?;
        let verdicts = builder.decide_part(part, part_table).await?;
        tables.insert(part.table.to_string(), verdicts_json(&verdicts));
    }

    Ok(json!({
        "kind": kind.name(),
        "recordId": record_id_text,
        "tables": tables,
    }))
}

/// A table's verdicts as the answer writes them: an operation not asked is left out.
fn verdicts_json(verdicts: &[(Operation, Verdict)]) -> Value {
    let mut out = Map::new();
    for (op, verdict) in verdicts {
        out.insert(op.key().to_string(), verdict.to_json());
    }
    Value::Object(out)
}

fn table_of(name: &str) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(name).ok_or_else(|| DomainError::Internal(format!("{name} table metadata missing")))
}

fn id_select() -> Map<String, Value> {
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select
}

/// The refusals a check answers with (`REFUSAL_CODES`): the permission ones, a plan, a missing
/// record. Anything else - the database, a check that could not run - is no answer about the
/// record.
const fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::NotAuthenticated(_)
            | DbError::Forbidden(_)
            | DbError::PaymentRequired(_)
            | DbError::NotFound(_)
    )
}

/// The write a check asks about, without making it.
#[derive(Debug)]
enum Ask {
    /// The row `id` of the table, changed or deleted.
    ById(Uuid),
    /// A new row of the table, as the page would send it.
    Create(PgRow),
}

/// What the record holds that a refusal is explained by. Ids in lower case.
#[derive(Debug, Clone, Default)]
struct RecordFacts {
    label_ids: Vec<String>,
    label_names: HashMap<String, String>,
    is_private: bool,
    is_owned_by_reader: bool,
    owner_team_ids: Vec<String>,
    owner_team_names: HashMap<String, String>,
}

impl RecordFacts {
    /// Whether a grant scoped to Owned given on `team_ids` reaches the record: the reader owns
    /// it, or one of those teams does.
    fn is_owned(&self, team_ids: &[String]) -> bool {
        self.is_owned_by_reader
            || self
                .owner_team_ids
                .iter()
                .any(|team_id| team_ids.contains(team_id))
    }
}

/// Where the reader's grants of one operation on one table reach (`OperationReach`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OperationReach {
    /// The labels its grants are limited to: none when one reaches further.
    label_ids: Vec<String>,
    /// The teams whose records an owned grant reaches - beside the labels, or every grant
    /// limited to owned records - or `None` when none is.
    owned_team_ids: Option<Vec<String>>,
    is_owned_only: bool,
    /// The labels a team's block takes away, for this operation.
    blocked_label_ids: Vec<String>,
}

/// One answer being worked out: the record, its reader, and what it holds, read once and only
/// when a refusal is explained.
struct Builder<'a> {
    service: &'a PgService,
    spec: &'static KindSpec,
    record_table: &'static PgTableDescriptor,
    record_id: Uuid,
    props: &'a InteractionProps,
    /// What the record holds, read the first time a refusal is explained; `Err` when it could
    /// not be read, which explains every refusal as `Other`.
    facts: Option<Result<RecordFacts, ()>>,
}

impl Builder<'_> {
    /// A part's operations: a new row naming the record, and one of its rows - or nothing of a
    /// change or a delete while the record has no row of the part.
    async fn decide_part(
        &mut self,
        part: &Part,
        table: &'static PgTableDescriptor,
    ) -> Result<Vec<(Operation, Verdict)>, DomainError> {
        let wants_row = part.operations.iter().any(|op| *op != Operation::Create);
        let row_id = match wants_row {
            true => self.find_one_row_of(part, table).await?,
            false => None,
        };
        let mut verdicts = Vec::new();
        for &op in part.operations {
            let verdict = match (op, row_id) {
                (Operation::Create, _) => {
                    let row = self.row_naming(part, table);
                    self.decide(table, op, Ask::Create(row)).await?
                }
                (_, Some(id)) => self.decide(table, op, Ask::ById(id)).await?,
                (_, None) => None,
            };
            if let Some(verdict) = verdict {
                verdicts.push((op, verdict));
            }
        }
        Ok(verdicts)
    }

    /// One row of the part on the record, read as OneUptime in the reader's project: every
    /// row of it is the same here.
    async fn find_one_row_of(
        &self,
        part: &Part,
        table: &'static PgTableDescriptor,
    ) -> Result<Option<Uuid>, DomainError> {
        let mut query = Map::new();
        query.insert(
            part.record_key.to_string(),
            Value::String(self.record_id.to_string()),
        );
        if let Some(project_id) = self.props.normalized_tenant_id() {
            query.insert("projectId".to_string(), Value::String(project_id));
        }
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&id_select()),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found
            .rows
            .first()
            .and_then(|row| row.get("_id"))
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok()))
    }

    /// A new row of a part, as the page would send it: naming the record, in the reader's
    /// project. What else the row holds - the note's words, the person given a role - the
    /// checks weigh the same for any value.
    fn row_naming(&self, part: &Part, table: &PgTableDescriptor) -> PgRow {
        let mut row = PgRow::new();
        row.insert(
            part.record_key.to_string(),
            Value::String(self.record_id.to_string()),
        );
        if let (Some(tenant_column), Some(project_id)) =
            (table.tenant_column, self.props.normalized_tenant_id())
        {
            row.insert(tenant_column.to_string(), Value::String(project_id));
        }
        row
    }

    /// One operation, as the checks answer it, and why when they refuse it. Refused on every
    /// record - the reader holds none of its permissions, or a block with no labels takes them
    /// away - nothing is read. `None` when the checks could not answer.
    async fn decide(
        &mut self,
        table: &'static PgTableDescriptor,
        op: Operation,
        ask: Ask,
    ) -> Result<Option<Verdict>, DomainError> {
        if self.is_refused_on_every_record(table, op)? {
            return Ok(Some(Verdict::refused(RefusalReason::Permission)));
        }
        let answer = self.ask(table, op, ask).await;
        match answer {
            None => Ok(None),
            Some(true) => Ok(Some(Verdict::Allowed)),
            Some(false) => Ok(Some(match self.explain(table, op).await {
                Ok(verdict) => verdict,
                Err(error) => {
                    // Refused all the same: only the why could not be read.
                    tracing::error!(error = %error, "the why of a refused record access could not be read");
                    Verdict::refused(RefusalReason::Other)
                }
            })),
        }
    }

    /// Whether the reader's permissions refuse `op` on `table` before any record is weighed
    /// (`isRefusedOnEveryRecord`): the project's plan, the table's permission, a block with no
    /// labels on it, and the read a write needs. The same on every record.
    fn is_refused_on_every_record(
        &self,
        table: &'static PgTableDescriptor,
        op: Operation,
    ) -> Result<bool, DomainError> {
        let props = self.props;
        if props.is_root || props.is_master_admin {
            return Ok(false);
        }
        let model = ModelPermissions::for_table(table);
        let request = op.request();
        let checked = self
            .service
            .rbac()
            .check_billing_permissions(table, props, request, None)
            .and_then(|()| check_table_level_permissions(&model, props, request))
            .and_then(|()| check_table_level_block_permissions(&model, props, request))
            .and_then(|()| check_table_level_read_for_write(&model, props, request));
        match checked {
            Ok(()) => Ok(false),
            Err(error) if is_refusal(&error) => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    /// What the write's own checks answer: allowed, refused, or nothing to say.
    async fn ask(
        &self,
        table: &'static PgTableDescriptor,
        op: Operation,
        ask: Ask,
    ) -> Option<bool> {
        let select = id_select();
        let answered = match (op, ask) {
            (Operation::Update, Ask::ById(id)) => self
                .service
                .find_one_updatable_by_id(table, id, &select, self.props)
                .await
                .map(|row| row.is_some()),
            (Operation::Delete, Ask::ById(id)) => self
                .service
                .find_one_deletable_by_id(table, id, &select, self.props)
                .await
                .map(|row| row.is_some()),
            (Operation::Create, Ask::Create(row)) => self
                .service
                .check_caller_may_create(table, row, self.props)
                .await
                .map(|()| true),
            (_, ask) => Err(DbError::Database(format!(
                "{} cannot be asked as {ask:?}",
                op.key()
            ))),
        };
        match answered {
            Ok(answer) => Some(answer),
            Err(error) if is_refusal(&error) => Some(false),
            Err(error) => {
                // A check that could not run says nothing about the record: the operation is
                // left out, and the reader's own permissions lock it as before. The write
                // itself is held to the rule whatever this says.
                tracing::debug!(
                    table = table.table_name,
                    operation = op.key(),
                    error = %error,
                    "a record's access could not be worked out for one operation"
                );
                None
            }
        }
    }

    /// Why the checks refused `op` on `table` for this record, from what they read: the record
    /// private and none of its owners letting the reader; a block of a team of theirs on a
    /// label the record carries; a grant limited to labels it does not carry, or to records
    /// neither they nor the grant's team own. Each weighed for the operation, for the read a
    /// write needs, and - for a part of the record - for the record it is read through.
    async fn explain(
        &mut self,
        table: &'static PgTableDescriptor,
        op: Operation,
    ) -> Result<Verdict, DbError> {
        let facts = self.facts().await?;
        let request = op.request();

        if facts.is_private {
            if let Some(kind) = kind_of(self.record_table.table_name) {
                let reaches = self
                    .service
                    .private_record_reached(table, request, self.record_id, kind, self.props)
                    .await?;
                if !reaches {
                    let reader_teams = reader_team_ids(self.props);
                    let team_names = facts
                        .owner_team_ids
                        .iter()
                        .filter(|team_id| reader_teams.contains(*team_id))
                        .filter_map(|team_id| facts.owner_team_names.get(team_id))
                        .filter(|name| !name.is_empty())
                        .cloned()
                        .collect();
                    return Ok(Verdict::Refused {
                        reason: RefusalReason::Private,
                        label_names: Vec::new(),
                        team_names,
                    });
                }
            }
        }

        let reaches = reaches_weighed(table, self.record_table, request, self.props);

        let blocked: Vec<&String> = facts
            .label_ids
            .iter()
            .filter(|label_id| {
                reaches
                    .iter()
                    .any(|reach| reach.blocked_label_ids.contains(*label_id))
            })
            .collect();
        if !blocked.is_empty() {
            return Ok(Verdict::Refused {
                reason: RefusalReason::BlockedLabels,
                label_names: blocked
                    .into_iter()
                    .filter_map(|label_id| facts.label_names.get(label_id))
                    .filter(|name| !name.is_empty())
                    .cloned()
                    .collect(),
                team_names: Vec::new(),
            });
        }

        for reach in &reaches {
            if !reach.label_ids.is_empty() {
                let carries = facts
                    .label_ids
                    .iter()
                    .any(|label_id| reach.label_ids.contains(label_id));
                let is_owned = reach
                    .owned_team_ids
                    .as_deref()
                    .is_some_and(|team_ids| facts.is_owned(team_ids));
                if carries || is_owned {
                    continue;
                }
                let reason = match reach.owned_team_ids {
                    Some(_) => RefusalReason::LabelsOrOwned,
                    None => RefusalReason::Labels,
                };
                return Ok(Verdict::Refused {
                    reason,
                    label_names: self.label_names(&reach.label_ids).await?,
                    team_names: Vec::new(),
                });
            }
            if reach.is_owned_only
                && !facts.is_owned(reach.owned_team_ids.as_deref().unwrap_or(&[]))
            {
                return Ok(Verdict::refused(RefusalReason::Owned));
            }
        }

        Ok(Verdict::refused(RefusalReason::Other))
    }

    /// What the record holds, read once.
    async fn facts(&mut self) -> Result<RecordFacts, DbError> {
        if self.facts.is_none() {
            let read = self.read_facts().await;
            if let Err(error) = &read {
                tracing::error!(error = %error, "what a record holds could not be read to explain a refusal");
            }
            self.facts = Some(read.map_err(|_| ()));
        }
        match &self.facts {
            Some(Ok(facts)) => Ok(facts.clone()),
            _ => Err(DbError::Database(
                "What the record holds could not be read.".to_string(),
            )),
        }
    }

    /// What a refusal is explained by, read as OneUptime in the reader's project: the record's
    /// labels and whether it is private, whether the reader is one of its owners, and the
    /// teams that own it, by name.
    async fn read_facts(&self) -> Result<RecordFacts, DbError> {
        let root = InteractionProps::root();
        let project = self.props.normalized_tenant_id();
        let in_project = |query: &mut Map<String, Value>| {
            if let Some(project_id) = &project {
                query.insert("projectId".to_string(), Value::String(project_id.clone()));
            }
        };
        let can_be_private = kind_of(self.record_table.table_name).is_some();

        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(self.record_id.to_string()));
        in_project(&mut query);
        let mut select = Map::new();
        select.insert("labels".to_string(), json!({ "_id": true, "name": true }));
        if can_be_private {
            select.insert("isPrivate".to_string(), Value::Bool(true));
        }
        let record = self
            .service
            .find_by(
                self.record_table,
                query,
                Some(&select),
                None,
                0,
                1,
                &root,
                false,
            )
            .await?
            .rows
            .into_iter()
            .next();

        let mut facts = RecordFacts::default();
        if let Some(record) = &record {
            for label in record
                .get("labels")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
            {
                let Some(id) = label.get("_id").and_then(id_text) else {
                    continue;
                };
                let name = label
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if !facts.label_ids.contains(&id) {
                    facts.label_ids.push(id.clone());
                }
                facts.label_names.insert(id, name);
            }
            facts.is_private =
                can_be_private && record.get("isPrivate") == Some(&Value::Bool(true));
        }

        if let Some(user_id) = self.props.user_id.as_deref() {
            let owner_users = table_of(self.spec.owner_user_table).map_err(domain_to_db)?;
            let mut query = Map::new();
            query.insert(
                self.spec.owner_key.to_string(),
                Value::String(self.record_id.to_string()),
            );
            query.insert("userId".to_string(), Value::String(user_id.to_string()));
            in_project(&mut query);
            facts.is_owned_by_reader = !self
                .service
                .find_by(
                    owner_users,
                    query,
                    Some(&id_select()),
                    None,
                    0,
                    1,
                    &root,
                    false,
                )
                .await?
                .rows
                .is_empty();
        }

        let owner_teams = table_of(self.spec.owner_team_table).map_err(domain_to_db)?;
        let mut query = Map::new();
        query.insert(
            self.spec.owner_key.to_string(),
            Value::String(self.record_id.to_string()),
        );
        in_project(&mut query);
        let mut select = Map::new();
        select.insert("teamId".to_string(), Value::Bool(true));
        select.insert("team".to_string(), json!({ "name": true }));
        let rows = self
            .service
            .find_by(
                owner_teams,
                query,
                Some(&select),
                None,
                0,
                OWNER_TEAMS_READ,
                &root,
                false,
            )
            .await?
            .rows;
        for row in rows {
            let Some(team_id) = row.get("teamId").and_then(id_text) else {
                continue;
            };
            let name = row
                .get("team")
                .and_then(|team| team.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !facts.owner_team_ids.contains(&team_id) {
                facts.owner_team_ids.push(team_id.clone());
            }
            facts.owner_team_names.insert(team_id, name);
        }
        Ok(facts)
    }

    /// The names of the labels a grant reaches, as the project wrote them, in the order the
    /// grants name them.
    async fn label_names(&self, label_ids: &[String]) -> Result<Vec<String>, DbError> {
        if label_ids.is_empty() {
            return Ok(Vec::new());
        }
        let labels = table_of("Label").map_err(domain_to_db)?;
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": label_ids }),
        );
        if let Some(project_id) = self.props.normalized_tenant_id() {
            query.insert("projectId".to_string(), Value::String(project_id));
        }
        let mut select = id_select();
        select.insert("name".to_string(), Value::Bool(true));
        let limit = u32::try_from(label_ids.len()).unwrap_or(u32::MAX);
        let rows = self
            .service
            .find_by(
                labels,
                query,
                Some(&select),
                None,
                0,
                limit,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        let mut names: HashMap<String, String> = HashMap::new();
        for row in rows {
            if let Some(id) = row.get("_id").and_then(id_text) {
                let name = row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                names.insert(id, name);
            }
        }
        Ok(label_ids
            .iter()
            .filter_map(|label_id| names.get(label_id))
            .filter(|name| !name.is_empty())
            .cloned()
            .collect())
    }
}

/// A `DomainError` raised where a `DbError` is answered, as the database's.
fn domain_to_db(error: DomainError) -> DbError {
    DbError::Database(error.to_string())
}

/// An id as text, in lower case.
fn id_text(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.as_str(),
        Value::Object(object) => object.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_lowercase())
}

/// Each id once, in lower case, in the order given.
fn unique_ids<'a>(ids: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        let id = id.trim().to_lowercase();
        if !id.is_empty() && !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The teams `rows` are granted on, each once, in lower case (`getTeamIdsOfRows`).
fn team_ids_of<'a>(rows: impl IntoIterator<Item = &'a UserPermission>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for row in rows {
        let Some(team_id) = row
            .team_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let team_id = team_id.to_lowercase();
        if !out.contains(&team_id) {
            out.push(team_id);
        }
    }
    out
}

/// The teams the reader's permissions in the project are granted on (`getReaderTeamIds`).
fn reader_team_ids(props: &InteractionProps) -> Vec<String> {
    let rows = props
        .normalized_tenant_id()
        .and_then(|project_id| props.tenant_access(&project_id))
        .map(|access| access.permissions.as_slice())
        .unwrap_or_default();
    team_ids_of(rows)
}

/// The permissions whose allow rows grant `op` (`HeldPermissionsUtil.getGrantingPermissions`):
/// the model's own, and its wildcard unless a block with no labels takes it away.
fn granting_permissions(
    held: &HeldPermissions,
    names: &[&'static str],
    wildcard: Option<&'static str>,
) -> Vec<&'static str> {
    let mut granting = names.to_vec();
    if let Some(wildcard) = wildcard {
        if !granting.is_empty() && !granting.contains(&wildcard) && !held.blocked.contains(wildcard)
        {
            granting.push(wildcard);
        }
    }
    granting
}

/// The grants the checks weighed for `op` on `table` (`getReachesWeighed`): the operation's
/// own, the read a write needs, and for a part the read - and on a change the update - of the
/// record it is read through.
fn reaches_weighed(
    table: &'static PgTableDescriptor,
    record_table: &'static PgTableDescriptor,
    op: DatabaseRequestType,
    props: &InteractionProps,
) -> Vec<OperationReach> {
    let mut weighed = vec![(table, op)];
    if op != DatabaseRequestType::Create {
        weighed.push((table, DatabaseRequestType::Read));
    }
    if table.table_name != record_table.table_name {
        weighed.push((record_table, DatabaseRequestType::Read));
        if op == DatabaseRequestType::Update {
            weighed.push((record_table, DatabaseRequestType::Update));
        }
    }
    weighed
        .into_iter()
        .map(|(table, op)| reach_of(table, props, op))
        .collect()
}

/// Where the reader's grants of `op` on `table` reach, by the rule's reading (`getReach`).
fn reach_of(
    table: &'static PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> OperationReach {
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    let names = RbacEngine::table_permissions(table, op);
    let wildcard = operational_wildcard_for(table, op);
    let blocking = label_blocking_permissions(&held, names, wildcard);
    let blocked_label_ids = unique_ids(
        held.rows
            .iter()
            .filter(|row| {
                row.is_block_row()
                    && row.has_labels()
                    && blocking.contains(&row.permission.as_str())
            })
            .flat_map(|row| &row.label_ids),
    );
    if op == DatabaseRequestType::Create {
        return create_reach(table, &held, names, wildcard, blocked_label_ids);
    }

    let grant = label_grant(table, &held, op, names, wildcard);
    match owned_only_team_ids(table, props, op) {
        Some(team_ids) => OperationReach {
            label_ids: grant.0,
            owned_team_ids: Some(team_ids.iter().map(Uuid::to_string).collect()),
            is_owned_only: true,
            blocked_label_ids,
        },
        None => OperationReach {
            label_ids: grant.0,
            owned_team_ids: grant.1,
            is_owned_only: false,
            blocked_label_ids,
        },
    }
}

/// What the caller's grants of `op` on `table` reach (`LabelAccess.getGrant`): the labels the
/// grants are limited to, and the teams of the grants scoped to Owned beside them - nothing to
/// narrow when one reaches the whole project, when none is limited to labels, or when the Owned
/// scope narrows nothing of the model.
fn label_grant(
    table: &PgTableDescriptor,
    held: &HeldPermissions,
    op: DatabaseRequestType,
    names: &[&'static str],
    wildcard: Option<&'static str>,
) -> (Vec<String>, Option<Vec<String>>) {
    let granting = granting_permissions(held, names, wildcard);
    let everything = (Vec::new(), None);
    if granting
        .iter()
        .any(|permission| held.allowed_project_wide.contains(*permission))
    {
        return everything;
    }
    let grants = |row: &&UserPermission| granting.contains(&row.permission.as_str());
    let label_ids = unique_ids(
        held.rows
            .iter()
            .filter(|row| row.is_allow_row() && row.is_limited_to_labels())
            .filter(grants)
            .flat_map(|row| &row.label_ids),
    );
    if label_ids.is_empty() {
        return everything;
    }
    let owned: Vec<&UserPermission> = held
        .rows
        .iter()
        .filter(|row| row.is_owned_scoped())
        .filter(grants)
        .collect();
    if owned.is_empty() {
        return (label_ids, None);
    }
    if !narrows_records(table, op) {
        return everything;
    }
    (label_ids, Some(team_ids_of(owned)))
}

/// What the caller's grants to create `table` reach (`CreateScopePermission.getCreateScope`).
fn create_reach(
    table: &PgTableDescriptor,
    held: &HeldPermissions,
    names: &[&'static str],
    wildcard: Option<&'static str>,
    blocked_label_ids: Vec<String>,
) -> OperationReach {
    let granting = granting_permissions(held, names, wildcard);
    let grant_rows: Vec<&UserPermission> = held
        .rows
        .iter()
        .filter(|row| row.is_allow_row() && granting.contains(&row.permission.as_str()))
        .collect();
    let owned = |row: &&&UserPermission| row.scope == Some(PermissionScope::Owned);
    // A row scoped to Owned reaches every record where the scope narrows nothing of it.
    let owned_reaches_everything = !narrows_records(table, DatabaseRequestType::Create);
    let is_project_wide = grant_rows
        .iter()
        .any(|row| row.is_project_wide() || (owned_reaches_everything && owned(&row)));
    let (label_rows, owned_rows): (Vec<&UserPermission>, Vec<&UserPermission>) =
        match is_project_wide {
            true => (Vec::new(), Vec::new()),
            false => (
                grant_rows
                    .iter()
                    .filter(|row| !owned(row) && row.has_labels())
                    .copied()
                    .collect(),
                grant_rows.iter().filter(owned).copied().collect(),
            ),
        };
    let is_owned_only = !is_project_wide && !grant_rows.is_empty() && label_rows.is_empty();
    let is_owned_beside_labels = !label_rows.is_empty() && !owned_rows.is_empty();
    let owned_team_ids = if is_owned_only {
        Some(team_ids_of(grant_rows.iter().copied()))
    } else if is_owned_beside_labels {
        Some(team_ids_of(owned_rows))
    } else {
        None
    };
    OperationReach {
        label_ids: unique_ids(label_rows.iter().flat_map(|row| &row.label_ids)),
        owned_team_ids,
        is_owned_only,
        blocked_label_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{find_column, UserTenantAccessPermission, UserType};

    const PROJECT: &str = "10272000-0000-4000-8000-000000000001";
    const USER: &str = "10272000-0000-4000-8000-0000000000b1";
    const PAYMENTS: &str = "10272000-0000-4000-8000-0000000000c1";
    const TEAM: &str = "10272000-0000-4000-8000-0000000000d1";

    fn reader(rows: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::public();
        props.user_type = UserType::User;
        props.user_id = Some(USER.to_string());
        props.tenant_id = Some(PROJECT.to_string());
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
        find_table(name).ok_or_else(|| name.to_string())
    }

    /// Every kind's tables are tables of the schema, each part naming the record by a column
    /// of its own, in `RECORD_ACCESS_TABLES`' order.
    #[test]
    fn each_kind_names_its_tables_and_their_keys() -> Result<(), String> {
        assert_eq!(
            RecordAccessKind::Incident.tables(),
            vec![
                "Incident",
                "IncidentStateTimeline",
                "IncidentInternalNote",
                "IncidentPublicNote",
                "IncidentMember",
                "IncidentOwnerUser",
                "IncidentOwnerTeam",
                "IncidentPostmortemActionItem",
                "IncidentVideoCall",
            ]
        );
        assert_eq!(
            RecordAccessKind::AlertEpisode.tables(),
            vec![
                "AlertEpisode",
                "AlertEpisodeStateTimeline",
                "AlertEpisodeInternalNote",
                "AlertEpisodeOwnerUser",
                "AlertEpisodeOwnerTeam",
            ]
        );
        for kind in RecordAccessKind::ALL {
            let spec = kind.spec();
            let record = table(spec.table)?;
            assert!(find_column(record, "_id").is_some());
            for owners in [spec.owner_user_table, spec.owner_team_table] {
                assert!(
                    find_column(table(owners)?, spec.owner_key).is_some(),
                    "{owners}"
                );
            }
            for part in spec.parts {
                let part_table = table(part.table)?;
                assert!(
                    find_column(part_table, part.record_key).is_some(),
                    "{}.{}",
                    part.table,
                    part.record_key
                );
                assert_eq!(
                    part_table.tenant_column,
                    Some("projectId"),
                    "{}",
                    part.table
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_path_names_a_record_by_its_id_or_is_refused_in_nodes_words() {
        let id = "10272000-0000-4000-8000-0000000000A1";
        assert!(matches!(
            parse_record_id(&format!("  {id}\n")),
            Ok((parsed, text)) if text == id && parsed.to_string() == id.to_lowercase()
        ));
        for raw in [
            "",
            "   ",
            "not-an-id",
            "10272000000040008000000000000a1",
            "{10272000-0000-4000-8000-0000000000a1}",
        ] {
            assert!(
                matches!(parse_record_id(raw), Err(DomainError::BadData(ref m)) if m == RECORD_ID_REFUSAL),
                "{raw}"
            );
        }
    }

    #[test]
    fn verdicts_are_written_as_the_dashboard_reads_them() {
        assert_eq!(
            Verdict::Allowed.to_json(),
            json!({ "isAllowed": true, "refusal": null })
        );
        assert_eq!(
            Verdict::Refused {
                reason: RefusalReason::Labels,
                label_names: vec!["Payments".to_string()],
                team_names: Vec::new(),
            }
            .to_json(),
            json!({
                "isAllowed": false,
                "refusal": { "reason": "Labels", "labelNames": ["Payments"], "teamNames": [] },
            })
        );
        assert_eq!(
            verdicts_json(&[
                (Operation::Create, Verdict::Allowed),
                (
                    Operation::Delete,
                    Verdict::refused(RefusalReason::Permission)
                ),
            ]),
            json!({
                "create": { "isAllowed": true, "refusal": null },
                "delete": {
                    "isAllowed": false,
                    "refusal": { "reason": "Permission", "labelNames": [], "teamNames": [] },
                },
            })
        );
    }

    /// A grant limited to labels reaches those labels; one scoped to Owned beside it adds the
    /// team it is given on; a grant over the whole project reaches every record.
    #[test]
    fn a_reach_reads_the_grants_as_the_rule_does() -> Result<(), String> {
        let members = table("IncidentMember")?;
        let incident = table("Incident")?;
        let limited =
            UserPermission::allow("EditIncidentMember").with_labels(vec![PAYMENTS.to_string()]);
        let props = reader(vec![UserPermission::allow("Viewer"), limited.clone()]);
        let reach = reach_of(members, &props, DatabaseRequestType::Update);
        assert_eq!(reach.label_ids, vec![PAYMENTS.to_string()]);
        assert_eq!(reach.owned_team_ids, None);
        assert!(!reach.is_owned_only);

        let mut owned =
            UserPermission::allow("EditProjectIncident").with_scope(PermissionScope::Owned);
        owned.team_id = Some(TEAM.to_uppercase());
        let props = reader(vec![UserPermission::allow("Viewer"), owned]);
        let reach = reach_of(incident, &props, DatabaseRequestType::Update);
        assert!(reach.is_owned_only);
        assert_eq!(reach.owned_team_ids, Some(vec![TEAM.to_string()]));
        assert!(reach.label_ids.is_empty());

        let props = reader(vec![UserPermission::allow("ProjectMember"), limited]);
        assert_eq!(
            reach_of(members, &props, DatabaseRequestType::Update),
            OperationReach::default()
        );

        let block =
            UserPermission::block("EditIncidentMember").with_labels(vec![PAYMENTS.to_uppercase()]);
        let props = reader(vec![UserPermission::allow("ProjectMember"), block]);
        let reach = reach_of(members, &props, DatabaseRequestType::Update);
        assert_eq!(reach.blocked_label_ids, vec![PAYMENTS.to_string()]);
        assert!(reach_of(members, &props, DatabaseRequestType::Create)
            .blocked_label_ids
            .is_empty());
        Ok(())
    }

    /// A create limited to labels reaches them; one scoped to Owned on a model the scope narrows
    /// is limited to owned records; one over the project reaches every record.
    #[test]
    fn a_create_reach_reads_the_create_scope() -> Result<(), String> {
        let members = table("IncidentMember")?;
        let held = |rows: Vec<UserPermission>| {
            let props = reader(rows);
            RbacEngine::held_permissions_for(&props, Some(PROJECT))
        };
        let names = RbacEngine::table_permissions(members, DatabaseRequestType::Create);
        let limited =
            UserPermission::allow("CreateIncidentMember").with_labels(vec![PAYMENTS.to_string()]);
        let reach = create_reach(members, &held(vec![limited]), names, None, Vec::new());
        assert_eq!(reach.label_ids, vec![PAYMENTS.to_string()]);
        assert_eq!(reach.owned_team_ids, None);
        assert!(!reach.is_owned_only);

        let reach = create_reach(
            members,
            &held(vec![UserPermission::allow("CreateIncidentMember")]),
            names,
            None,
            Vec::new(),
        );
        assert_eq!(reach, OperationReach::default());
        Ok(())
    }

    #[test]
    fn the_grants_weighed_follow_the_record_a_part_is_read_through() -> Result<(), String> {
        let members = table("IncidentMember")?;
        let incident = table("Incident")?;
        let props = reader(Vec::new());
        assert_eq!(
            reaches_weighed(incident, incident, DatabaseRequestType::Update, &props).len(),
            2
        );
        assert_eq!(
            reaches_weighed(members, incident, DatabaseRequestType::Create, &props).len(),
            2
        );
        assert_eq!(
            reaches_weighed(members, incident, DatabaseRequestType::Update, &props).len(),
            4
        );
        assert_eq!(
            reaches_weighed(members, incident, DatabaseRequestType::Delete, &props).len(),
            3
        );
        Ok(())
    }
}

//! The tables a Power BI dataflow's entities read (Node's `Bi/PowerBiDataflows.ts`, at
//! `9d77202ce4e`, #9551).
//!
//! A dataset built on a dataflow reads one of its entities (`PowerPlatform.Dataflows`, then the
//! workspace, the dataflow and the entity: [`super::power_query`]), and the scan names only the
//! dataflow. What the entity reads is in the dataflow's definition, which Power BI's admin API
//! exports (`admin/dataflows/{id}/export`, 200 requests an hour): its model.json, whose
//! `pbi:mashup` document is a section document of the dataflow's queries. Each entity is its
//! query of that name, read as a dataset's table is, with the dataflow's parameters and its other
//! queries as its context. An entity linked from another dataflow reads that dataflow's entity in
//! turn, a few dataflows deep.
//!
//! Only the dataflows the charted datasets read are exported, and each once until it changes (the
//! scan says when it last did): a read keeps each definition it read, and the exports of the last
//! hour, so one read exports at most [`MAX_DATAFLOW_EXPORTS_PER_READ`] and all reads together stay
//! under Power BI's hourly limit, with room to spare. A definition Power BI would not give is asked
//! for again a day later; a 429 stops the read's exports, and the rest wait for the next read.
//!
//! Not read by the Power BI read yet: it comes with the workspace scan that names the dataflows.

use crate::data_observability::bi::matching::bi_database_source;
use crate::data_observability::bi::power_query::{
    read_power_query_dataset, read_power_query_section, unique_dataflow_entities,
    PowerQueryDataflowEntity, PowerQueryDataset, PowerQuerySource, PowerQueryTable,
};
use crate::data_observability::bi::request_error::BiRequestError;
use crate::data_observability::bi::tables::{unique_tables, BiTableRef};
use crate::data_observability::bi_lineage::BiSource;
use crate::data_observability::js::{clamp_utf16, date_parse, js_trim};
use crate::tool_import::json_text::in_key_order;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// The reader's version: a definition read by an older one is read again when there is room
/// (`POWER_BI_DATAFLOW_READER_VERSION`).
pub const POWER_BI_DATAFLOW_READER_VERSION: f64 = 1.0;
/// The most dataflow definitions one read exports (`MAX_DATAFLOW_EXPORTS_PER_READ`).
pub const MAX_DATAFLOW_EXPORTS_PER_READ: usize = 60;
/// Power BI exports 200 definitions an hour: reads keep 20 of them spare, for anything else that
/// asks (`POWER_BI_DATAFLOW_EXPORTS_PER_HOUR`).
pub const POWER_BI_DATAFLOW_EXPORTS_PER_HOUR: usize = 180;
/// How long a definition Power BI would not give waits before it is asked for again
/// (`DATAFLOW_RETRY_AFTER_IN_MS`).
pub const DATAFLOW_RETRY_AFTER_IN_MS: i64 = 24 * 60 * 60 * 1000;
/// How often a definition is read again when the scan does not say when its dataflow changed
/// (`DATAFLOW_READ_AGAIN_AFTER_IN_MS`).
pub const DATAFLOW_READ_AGAIN_AFTER_IN_MS: i64 = 24 * 60 * 60 * 1000;
/// How many dataflows deep linked entities are followed.
const MAX_LINKED_DEPTH: usize = 5;
/// The most entities kept of one dataflow.
const MAX_ENTITIES_PER_DATAFLOW: usize = 500;
/// The most dataflow definitions kept in all (`MAX_DATAFLOW_DEFINITIONS`).
pub const MAX_DATAFLOW_DEFINITIONS: usize = 2_000;
const HOUR_IN_MS: i64 = 60 * 60 * 1000;
/// The longest reason kept, in UTF-16 units.
const MAX_REASON_LENGTH: usize = 300;
/// How many rounds of exports one read takes: each round reads the dataflows the last one's
/// linked entities named.
const MAX_EXPORT_ROUNDS: usize = 3;

/// One entity of a dataflow, as its definition reads it (`PowerBiDataflowEntityRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiDataflowEntityRead {
    /// The tables it reads.
    pub tables: Vec<BiTableRef>,
    /// The databases its connector calls name.
    pub sources: Vec<PowerQuerySource>,
    /// Other dataflows' entities it reads (a linked entity).
    pub dataflow_entities: Vec<PowerQueryDataflowEntity>,
}

/// A dataflow's entities by their query's name, as a JavaScript object holds them: a name set
/// again keeps its place, and the names are listed in JavaScript's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataflowEntities(Vec<(String, PowerBiDataflowEntityRead)>);

impl DataflowEntities {
    /// `entities[name] = read`.
    pub fn set(&mut self, name: &str, read: PowerBiDataflowEntityRead) {
        match self.0.iter_mut().find(|(known, _)| known == name) {
            Some((_, known)) => *known = read,
            None => self.0.push((name.to_string(), read)),
        }
    }

    /// `entities[name]`.
    pub fn get(&self, name: &str) -> Option<&PowerBiDataflowEntityRead> {
        self.0
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, read)| read)
    }

    /// `Object.entries(entities)`: each entity, in JavaScript's order of an object's keys.
    pub fn entries(&self) -> Vec<(&str, &PowerBiDataflowEntityRead)> {
        in_key_order(
            self.0
                .iter()
                .map(|(name, read)| (name.as_str(), (name.as_str(), read))),
        )
    }

    /// `Object.keys(entities)`.
    pub fn names(&self) -> Vec<&str> {
        self.entries().into_iter().map(|(name, _)| name).collect()
    }
}

/// What a read keeps of a dataflow's definition (`PowerBiDataflowDefinition`).
#[derive(Debug, Clone, PartialEq)]
pub struct PowerBiDataflowDefinition {
    /// When the dataflow last changed, as the scan said when its definition was read (ISO).
    pub modified_at: Option<String>,
    /// When it was read (ISO).
    pub read_at: String,
    /// Each entity, by its query's name: none when Power BI would not give the definition.
    pub entities: Option<DataflowEntities>,
    /// Why it was not read, in Power BI's words; none when it was.
    pub error: Option<String>,
    /// The reader's version that read it.
    pub version: f64,
}

/// A dataflow as the scan names it: what finds it by a dataset's name for it
/// (`PowerBiDataflowName`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerBiDataflowName {
    /// Its id, in lower case.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its workspace's id, in lower case.
    pub workspace_id: String,
    /// When it last changed, as Power BI says (ISO).
    pub modified_at: Option<String>,
}

/// Every dataflow the scan names, by id and by name in lower case (`PowerBiDataflowIndex`).
#[derive(Debug, Clone, Default)]
pub struct PowerBiDataflowIndex {
    /// By id.
    pub by_id: HashMap<String, PowerBiDataflowName>,
    /// By name, in lower case: every dataflow of that name, in the scan's order.
    pub by_name: HashMap<String, Vec<PowerBiDataflowName>>,
}

/// Every dataflow the scan names, by id and by name (`indexPowerBiDataflows`).
pub fn index_power_bi_dataflows(dataflows: &[PowerBiDataflowName]) -> PowerBiDataflowIndex {
    let mut index = PowerBiDataflowIndex::default();
    for dataflow in dataflows {
        index.by_id.insert(dataflow.id.clone(), dataflow.clone());
        index
            .by_name
            .entry(dataflow.name.to_lowercase())
            .or_default()
            .push(dataflow.clone());
    }
    index
}

/// `value`, where it is text that is not empty (JavaScript's truthy text).
fn truthy(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

/// The dataflow an entity reference names (`findDataflowId`): by its id, or by its name - in the
/// workspace it names, where it names one - when one dataflow alone has that name. None when it
/// names none the scan knows by name; an id is always the dataflow's, known or not.
pub fn find_dataflow_id(
    entity: &PowerQueryDataflowEntity,
    index: &PowerBiDataflowIndex,
) -> Option<String> {
    if let Some(id) = truthy(entity.dataflow_id.as_deref()) {
        return Some(id.to_string());
    }
    let name = entity
        .dataflow_name
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let workspace = truthy(entity.workspace_id.as_deref());
    let named: Vec<&PowerBiDataflowName> = index
        .by_name
        .get(&name)
        .map(|named| {
            named
                .iter()
                .filter(|dataflow| workspace.is_none_or(|id| dataflow.workspace_id == id))
                .collect()
        })
        .unwrap_or_default();
    match named.as_slice() {
        [only] => Some(only.id.clone()),
        _ => None,
    }
}

/// A dataflow's exported definition (model.json) as its entities (`readPowerBiDataflowExport`):
/// each query of its `pbi:mashup` document, read with the others as its context. None when it
/// holds no document.
pub fn read_power_bi_dataflow_export(exported: &Value) -> Option<DataflowEntities> {
    let document = exported
        .as_object()?
        .get("pbi:mashup")?
        .as_object()?
        .get("document")?
        .as_str()?;
    if js_trim(document).is_empty() {
        return None;
    }
    let queries = read_power_query_section(document);
    let mut entities = DataflowEntities::default();
    for query in queries.iter().take(MAX_ENTITIES_PER_DATAFLOW) {
        let read = read_power_query_dataset(&PowerQueryDataset {
            tables: vec![PowerQueryTable {
                name: query.name.clone(),
                sources: vec![query.expression.clone()],
            }],
            expressions: queries.clone(),
        });
        entities.set(
            &query.name,
            PowerBiDataflowEntityRead {
                tables: unique_tables(read.tables),
                sources: read.sources,
                dataflow_entities: read.dataflow_entities,
            },
        );
    }
    Some(entities)
}

/// What a dataset's dataflow entities read, and those that could not be read
/// (`PowerBiDataflowResolution`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiDataflowResolution {
    /// The tables they read, each once.
    pub tables: Vec<BiTableRef>,
    /// The databases those come from.
    pub sources: Vec<BiSource>,
    /// Entities whose dataflow's definition is not read yet: it is exported within Power BI's
    /// limit.
    pub is_pending: bool,
    /// Entities that could not be read, and why (Power BI's words, or OneUptime's).
    pub unread_reasons: Vec<String>,
}

/// A reason as a sentence, so it reads whole inside another: "Power BI answered 403: Forbidden."
/// (`asReasonSentence`).
pub fn as_reason_sentence(text: &str) -> String {
    let trimmed = js_trim(text);
    if trimmed.ends_with(['.', '!', '?']) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.")
    }
}

/// An entity of a definition by its name (`entityOf`): as written, else the first whose name
/// differs only in case - M names are case-sensitive, but an entity is never two names apart by
/// case alone.
fn entity_of<'d>(
    definition: &'d PowerBiDataflowDefinition,
    name: &str,
) -> Option<&'d PowerBiDataflowEntityRead> {
    let entities = definition.entities.as_ref()?;
    if let Some(read) = entities.get(name) {
        return Some(read);
    }
    let lower = name.to_lowercase();
    entities
        .entries()
        .into_iter()
        .find(|(known, _)| known.to_lowercase() == lower)
        .map(|(_, read)| read)
}

/// What a dataset's dataflow entities read (`resolveDataflowEntities`): each entity's tables and
/// the databases they come from, through linked entities a few dataflows deep.
pub fn resolve_dataflow_entities(
    entities: &[PowerQueryDataflowEntity],
    definitions: &HashMap<String, PowerBiDataflowDefinition>,
    index: &PowerBiDataflowIndex,
) -> PowerBiDataflowResolution {
    let mut resolution = PowerBiDataflowResolution::default();
    let mut tables: Vec<BiTableRef> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut frontier = unique_dataflow_entities(entities.to_vec());
    for _depth in 0..MAX_LINKED_DEPTH {
        if frontier.is_empty() {
            break;
        }
        let mut next: Vec<PowerQueryDataflowEntity> = Vec::new();
        for entity in &frontier {
            let Some(dataflow_id) = find_dataflow_id(entity, index) else {
                resolution.unread_reasons.push(format!(
                    "OneUptime found no one dataflow named {}.",
                    truthy(entity.dataflow_name.as_deref()).unwrap_or("as the dataset names it")
                ));
                continue;
            };
            let key = format!("{dataflow_id}\u{0}{}", entity.entity.to_lowercase());
            if !visited.insert(key) {
                continue;
            }
            let Some(definition) = definitions.get(&dataflow_id) else {
                resolution.is_pending = true;
                continue;
            };
            if definition.entities.is_none() {
                resolution.unread_reasons.push(as_reason_sentence(
                    truthy(definition.error.as_deref())
                        .unwrap_or("Power BI did not export its definition."),
                ));
                continue;
            }
            let Some(read) = entity_of(definition, &entity.entity) else {
                resolution.unread_reasons.push(format!(
                    "Its dataflow has no query named {}.",
                    clamp_utf16(&entity.entity, 100)
                ));
                continue;
            };
            tables.extend(read.tables.iter().cloned());
            resolution.sources.extend(read.sources.iter().map(|source| {
                bi_database_source(
                    &source.engine,
                    source.host.as_deref(),
                    source.database.as_deref(),
                )
            }));
            next.extend(read.dataflow_entities.iter().cloned());
        }
        frontier = next;
    }
    resolution.tables = unique_tables(tables);
    resolution
}

/// Every dataflow some entities read, through linked entities as far as their definitions are
/// known (`getNeededDataflowIds`): those named first, each once.
pub fn get_needed_dataflow_ids(
    entities: &[PowerQueryDataflowEntity],
    definitions: &HashMap<String, PowerBiDataflowDefinition>,
    index: &PowerBiDataflowIndex,
) -> Vec<String> {
    let mut needed: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut frontier: Vec<PowerQueryDataflowEntity> = entities.to_vec();
    for _depth in 0..MAX_LINKED_DEPTH {
        if frontier.is_empty() {
            break;
        }
        let mut next: Vec<PowerQueryDataflowEntity> = Vec::new();
        for entity in &frontier {
            let Some(dataflow_id) = find_dataflow_id(entity, index) else {
                continue;
            };
            if seen.insert(dataflow_id.clone()) {
                needed.push(dataflow_id.clone());
            }
            if let Some(read) = definitions
                .get(&dataflow_id)
                .and_then(|definition| entity_of(definition, &entity.entity))
            {
                next.extend(read.dataflow_entities.iter().cloned());
            }
        }
        frontier = next;
    }
    needed
}

/// Milliseconds since the epoch of `at`.
fn ms_of(at: DateTime<Utc>) -> i64 {
    at.timestamp_millis()
}

/// `now.toISOString()`.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Whether a dataflow's definition is to be exported now (`isDataflowDefinitionStale`): never
/// read, changed, or read by an older reader; one Power BI would not give, a day later; one the
/// scan gives no time for, daily.
pub fn is_dataflow_definition_stale(
    definition: Option<&PowerBiDataflowDefinition>,
    modified_at: Option<&str>,
    now: DateTime<Utc>,
) -> bool {
    let Some(definition) = definition else {
        return true;
    };
    // `new Date(readAt)` of text no date reads is NaN, and NaN is never old enough.
    let age = date_parse(&definition.read_at).map(|read_at| ms_of(now) - read_at);
    if truthy(definition.error.as_deref()).is_some() {
        return age.is_some_and(|age| age >= DATAFLOW_RETRY_AFTER_IN_MS);
    }
    if definition.version != POWER_BI_DATAFLOW_READER_VERSION {
        return true;
    }
    if let Some(modified_at) = truthy(modified_at) {
        return definition.modified_at.as_deref() != Some(modified_at);
    }
    age.is_some_and(|age| age >= DATAFLOW_READ_AGAIN_AFTER_IN_MS)
}

/// Whether an export at `at` was within the hour before `now`: what still counts.
fn is_recent(at: &str, now: DateTime<Utc>) -> bool {
    date_parse(at).is_some_and(|time| ms_of(now) - time < HOUR_IN_MS)
}

/// The exports this read may spend (`getDataflowExportRoom`): its own most, and what the last
/// hour's reads left of Power BI's limit.
pub fn get_dataflow_export_room(exported_at: &[String], now: DateTime<Utc>) -> usize {
    let last_hour = exported_at.iter().filter(|at| is_recent(at, now)).count();
    MAX_DATAFLOW_EXPORTS_PER_READ.min(POWER_BI_DATAFLOW_EXPORTS_PER_HOUR.saturating_sub(last_hour))
}

/// The exports of the last hour, as kept: older ones no longer count (`keepRecentExports`).
pub fn keep_recent_exports(exported_at: &[String], now: DateTime<Utc>) -> Vec<String> {
    exported_at
        .iter()
        .filter(|at| is_recent(at, now))
        .cloned()
        .collect()
}

/// A definition read now, or why it was not (`definitionOf`).
pub fn definition_of(
    exported: Option<&Value>,
    error: Option<&BiRequestError>,
    modified_at: Option<String>,
    now: DateTime<Utc>,
) -> PowerBiDataflowDefinition {
    let entities = match error {
        None => exported.and_then(read_power_bi_dataflow_export),
        Some(_) => None,
    };
    let error = match (&entities, error) {
        (Some(_), _) => None,
        (None, Some(error)) => Some(clamp_utf16(&error.message, MAX_REASON_LENGTH).into_owned()),
        (None, None) => Some("Power BI's export of the dataflow held no queries.".to_string()),
    };
    PowerBiDataflowDefinition {
        modified_at,
        read_at: iso(now),
        entities,
        error,
        version: POWER_BI_DATAFLOW_READER_VERSION,
    }
}

/// What asks Power BI for a dataflow's definition (`admin/dataflows/{id}/export`).
#[async_trait]
pub trait DataflowExporter: Send + Sync {
    /// The dataflow's exported definition, or Power BI's error.
    async fn export_definition(&self, dataflow_id: &str) -> Result<Value, BiRequestError>;
}

/// The definitions a read knows, and keeps (`PowerBiDataflowsRead`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PowerBiDataflowsRead {
    /// Every definition known now, by id: what the tenant is put together with.
    pub definitions: HashMap<String, PowerBiDataflowDefinition>,
    /// Those still read by a charted dataset, the dataflows named first: what the read keeps.
    pub kept: Vec<(String, PowerBiDataflowDefinition)>,
    /// The exports of the last hour, this read's included.
    pub exported_at: Vec<String>,
}

/// What a read of the dataflows starts from.
#[derive(Debug, Clone)]
pub struct DataflowsToRead<'a> {
    /// The dataflow entities the charted datasets read.
    pub entities: &'a [PowerQueryDataflowEntity],
    /// Every dataflow the scan names.
    pub index: &'a PowerBiDataflowIndex,
    /// The definitions the last read kept, by id.
    pub kept: &'a HashMap<String, PowerBiDataflowDefinition>,
    /// The exports the last reads made (ISO).
    pub exported_at: &'a [String],
    /// Now.
    pub now: DateTime<Utc>,
}

/// The definitions of the dataflows some entities read (`readPowerBiDataflows`): those kept while
/// they are fresh, the others exported now - the dataflows the charted datasets read first, then
/// those their linked entities read - while the read has room under Power BI's hourly limit. A 429
/// stops the read's exports; anything else Power BI says is kept as why, and asked again a day
/// later.
pub async fn read_power_bi_dataflows(
    data: &DataflowsToRead<'_>,
    exporter: &dyn DataflowExporter,
) -> PowerBiDataflowsRead {
    let mut definitions = data.kept.clone();
    let mut exported_at = keep_recent_exports(data.exported_at, data.now);
    let mut room = get_dataflow_export_room(&exported_at, data.now);
    let mut is_limited = false;
    let mut asked: HashSet<String> = HashSet::new();
    let modified_at_of = |dataflow_id: &str| -> Option<String> {
        data.index
            .by_id
            .get(dataflow_id)
            .and_then(|dataflow| truthy(dataflow.modified_at.as_deref()))
            .map(str::to_string)
    };
    for _round in 0..MAX_EXPORT_ROUNDS {
        if room == 0 || is_limited {
            break;
        }
        let stale: Vec<String> = get_needed_dataflow_ids(data.entities, &definitions, data.index)
            .into_iter()
            .filter(|dataflow_id| {
                !asked.contains(dataflow_id)
                    && is_dataflow_definition_stale(
                        definitions.get(dataflow_id),
                        modified_at_of(dataflow_id).as_deref(),
                        data.now,
                    )
            })
            .collect();
        if stale.is_empty() {
            break;
        }
        for dataflow_id in stale {
            if room == 0 {
                break;
            }
            let modified_at = modified_at_of(&dataflow_id);
            asked.insert(dataflow_id.clone());
            room -= 1;
            exported_at.push(iso(data.now));
            match exporter.export_definition(&dataflow_id).await {
                Ok(exported) => {
                    let definition = definition_of(Some(&exported), None, modified_at, data.now);
                    definitions.insert(dataflow_id, definition);
                }
                // Power BI asked for fewer: the rest wait for the next read, what is kept stands.
                Err(error) if error.is_too_many_requests() => {
                    is_limited = true;
                    break;
                }
                Err(error) => {
                    let definition = definition_of(None, Some(&error), modified_at, data.now);
                    definitions.insert(dataflow_id, definition);
                }
            }
        }
    }
    let kept = get_needed_dataflow_ids(data.entities, &definitions, data.index)
        .into_iter()
        .take(MAX_DATAFLOW_DEFINITIONS)
        .filter_map(|dataflow_id| {
            let definition = definitions.get(&dataflow_id)?.clone();
            Some((dataflow_id, definition))
        })
        .collect();
    PowerBiDataflowsRead {
        definitions,
        kept,
        exported_at,
    }
}

/// Text, where the value is text (`readText`).
fn text_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

/// Text a date reads, where the value is such text (`readTimeText`).
fn time_text_of(value: Option<&Value>) -> Option<String> {
    text_of(value).filter(|text| !text.is_empty() && date_parse(text).is_some())
}

/// A table as a kept definition holds it.
fn table_of(value: &Value) -> Option<BiTableRef> {
    let table = value.as_object()?;
    let name = table.get("table")?.as_str()?;
    if name.is_empty() {
        return None;
    }
    Some(BiTableRef {
        database: text_of(table.get("database")),
        schema: text_of(table.get("schema")),
        table: name.to_string(),
        engine: text_of(table.get("engine")),
        host: text_of(table.get("host")),
        is_database_exact: table.get("isDatabaseExact").and_then(Value::as_bool) == Some(true),
        is_entity_set: table.get("isEntitySet").and_then(Value::as_bool) == Some(true),
    })
}

/// A table as a kept definition writes it: as JavaScript writes the reference, a flag only when
/// it is set.
fn table_json(table: &BiTableRef) -> Value {
    let mut written = json!({
        "database": table.database,
        "schema": table.schema,
        "table": table.table,
        "engine": table.engine,
        "host": table.host,
    });
    if let Some(written) = written.as_object_mut() {
        if table.is_database_exact {
            written.insert("isDatabaseExact".to_string(), Value::Bool(true));
        }
        if table.is_entity_set {
            written.insert("isEntitySet".to_string(), Value::Bool(true));
        }
    }
    written
}

/// An entity's read, as a kept definition holds it (`readEntityRead`): the tables, sources and
/// dataflow entities of the shape kept, the others left out.
fn entity_read_of(value: &Value) -> Option<PowerBiDataflowEntityRead> {
    let read = value.as_object()?;
    let items = |name: &str| -> Vec<Value> {
        read.get(name)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    Some(PowerBiDataflowEntityRead {
        tables: items("tables").iter().filter_map(table_of).collect(),
        sources: items("sources")
            .iter()
            .filter_map(|source| {
                let engine = source
                    .get("engine")?
                    .as_str()
                    .filter(|engine| !engine.is_empty())?;
                Some(PowerQuerySource {
                    engine: engine.to_string(),
                    host: text_of(source.get("host")),
                    database: text_of(source.get("database")),
                })
            })
            .collect(),
        dataflow_entities: items("dataflowEntities")
            .iter()
            .filter_map(|entity| {
                let name = entity
                    .get("entity")?
                    .as_str()
                    .filter(|name| !name.is_empty())?;
                Some(PowerQueryDataflowEntity {
                    workspace_id: text_of(entity.get("workspaceId")),
                    workspace_name: text_of(entity.get("workspaceName")),
                    dataflow_id: text_of(entity.get("dataflowId")),
                    dataflow_name: text_of(entity.get("dataflowName")),
                    entity: name.to_string(),
                })
            })
            .collect(),
    })
}

impl PowerBiDataflowDefinition {
    /// The definition as a read keeps it.
    pub fn to_json(&self) -> Value {
        let entities = self.entities.as_ref().map(|entities| {
            let mut written = Map::new();
            for (name, read) in entities.entries() {
                written.insert(
                    name.to_string(),
                    json!({
                        "tables": read.tables.iter().map(table_json).collect::<Vec<_>>(),
                        "sources": read.sources.iter().map(|source| json!({
                            "engine": source.engine,
                            "host": source.host,
                            "database": source.database,
                        })).collect::<Vec<_>>(),
                        "dataflowEntities": read.dataflow_entities.iter().map(|entity| json!({
                            "workspaceId": entity.workspace_id,
                            "workspaceName": entity.workspace_name,
                            "dataflowId": entity.dataflow_id,
                            "dataflowName": entity.dataflow_name,
                            "entity": entity.entity,
                        })).collect::<Vec<_>>(),
                    }),
                );
            }
            Value::Object(written)
        });
        json!({
            "modifiedAt": self.modified_at,
            "readAt": self.read_at,
            "entities": entities,
            "error": self.error,
            "version": crate::data_observability::js::json_number(self.version),
        })
    }
}

/// The definitions a read kept, read back strictly (`readDataflowDefinitions`): one that does not
/// fit is left out, and read again. Each definition, and each entity, in the order the kept JSON
/// object lists them, which is its keys' order here where JavaScript's was the order they were
/// set in: that order tells two entities apart only by names that differ in case alone, which M
/// never has.
pub fn read_dataflow_definitions(value: &Value) -> Vec<(String, PowerBiDataflowDefinition)> {
    let mut definitions: Vec<(String, PowerBiDataflowDefinition)> = Vec::new();
    let Some(kept) = value.as_object() else {
        return definitions;
    };
    for (id, entry_value) in kept {
        let Some(entry) = entry_value.as_object() else {
            continue;
        };
        let Some(read_at) = time_text_of(entry.get("readAt")) else {
            continue;
        };
        if definitions.len() >= MAX_DATAFLOW_DEFINITIONS {
            continue;
        }
        let entities = entry
            .get("entities")
            .and_then(Value::as_object)
            .map(|kept| {
                let mut entities = DataflowEntities::default();
                for (name, read) in kept {
                    if let Some(read) = entity_read_of(read) {
                        entities.set(name, read);
                    }
                }
                entities
            });
        let error = if entities.is_some() {
            None
        } else {
            Some(
                text_of(entry.get("error"))
                    .filter(|error| !error.is_empty())
                    .unwrap_or_else(|| "Not read.".to_string()),
            )
        };
        definitions.push((
            id.clone(),
            PowerBiDataflowDefinition {
                modified_at: time_text_of(entry.get("modifiedAt")),
                read_at,
                entities,
                error,
                version: entry.get("version").and_then(Value::as_f64).unwrap_or(0.0),
            },
        ));
    }
    definitions
}

#[cfg(test)]
mod tests;

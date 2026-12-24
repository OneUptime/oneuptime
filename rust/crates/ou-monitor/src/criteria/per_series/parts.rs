//! Judging the parts of a server or a network device one at a time: its disks, or its ports,
//! optics and table rows, which a criteria names all at once with "*".
//!
//! A walk reads up to 16,384 ports, and every one is judged. So that this takes time by their
//! number and not by its square, a part is judged on a check that lists nothing but itself
//! ([`PartView`]), what a criteria asks of the server or device as a whole is judged once for all
//! of them, and the earlier checks of all of them are read together ([`ReadTogether`]).

use super::device_parts::{every_one_of_device, ports, rows_of_table, INTERFACES, TRANSCEIVERS};
use super::*;
use ou_domain_core::hooks::snmp_oid_validation::normalize_table_key;

/// How many parts are judged before other work of the server gets its turn.
const PARTS_BETWEEN_TURNS: usize = 64;

/// What the "*" of a filter stands for.
#[derive(Debug, Clone)]
pub(super) enum EveryOne {
    Disk,
    Interface,
    Transceiver,
    /// Every row of the table with this key.
    RowOf(String),
}

impl PartialEq for EveryOne {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::RowOf(key), Self::RowOf(other)) => key.eq_ignore_ascii_case(other),
            (Self::Disk, Self::Disk)
            | (Self::Interface, Self::Interface)
            | (Self::Transceiver, Self::Transceiver) => true,
            _ => false,
        }
    }
}

/// How a filter names a part, in the place of its "*".
#[derive(Debug, Clone)]
pub(super) enum PartName {
    /// The server or device as a whole, which no filter names.
    Whole,
    Disk(String),
    /// A port, and the optic in it.
    Port(String),
    Row {
        table: String,
        row: String,
    },
}

impl PartName {
    /// Whether the part is one of those that a filter's "*" stands for.
    fn is_one_of(&self, every_one: &EveryOne) -> bool {
        match (self, every_one) {
            (Self::Disk(_), EveryOne::Disk)
            | (Self::Port(_), EveryOne::Interface | EveryOne::Transceiver) => true,
            (Self::Row { table, .. }, EveryOne::RowOf(key)) => key.eq_ignore_ascii_case(table),
            _ => false,
        }
    }

    /// A filter on every such part, as it reads for this one alone.
    fn in_place_of_every_one(&self, filter: &Map<String, Value>) -> Map<String, Value> {
        let (options, option, name) = match self {
            Self::Whole => return filter.clone(),
            Self::Disk(path) => ("serverMonitorOptions", "diskPath", path),
            Self::Port(name) => ("snmpMonitorOptions", "interfaceName", name),
            Self::Row { row, .. } => ("snmpMonitorOptions", "tableRow", row),
        };
        let mut filter = filter.clone();
        if let Some(Value::Object(options)) = filter.get_mut(options) {
            options.insert(option.to_string(), Value::String(name.clone()));
        }
        filter
    }
}

/// One part of what a monitor watches: a disk, a port, a row of an SNMP table.
pub(super) struct CheckedPart {
    /// What kind of part it is, before its name in the finding.
    heading: &'static str,
    /// What it is called in the finding. Empty for the monitor as a whole.
    shown: String,
    fingerprint: String,
    labels: Map<String, Value>,
    name: PartName,
    /// Its row of the Series card.
    row: Option<MonitorEvaluationSeriesRow>,
}

/// How the Series card shows a kind of part.
pub(super) struct PartWords {
    pub(super) heading: &'static str,
    pub(super) value_kind: &'static str,
    pub(super) unit: Option<&'static str>,
}

impl CheckedPart {
    /// A part known by its labels. `measure` is what the Series card says was read of it.
    pub(super) fn new(
        words: &PartWords,
        name: PartName,
        shown: String,
        measure: String,
        labels: Map<String, Value>,
    ) -> Self {
        let fingerprint = compute_series_fingerprint(&labels);
        Self {
            heading: words.heading,
            shown,
            row: Some(MonitorEvaluationSeriesRow {
                fingerprint: fingerprint.clone(),
                labels: labels_to_btree(&labels),
                value_kind: words.value_kind.to_string(),
                value: None,
                unit: words.unit.map(str::to_string),
                metric_name: Some(measure),
                met_criteria_ids: Vec::new(),
                is_keeping_status: None,
            }),
            fingerprint,
            labels,
            name,
        }
    }

    /// The monitor as a whole, for a criteria that names no "*".
    fn whole_monitor() -> Self {
        Self {
            heading: "",
            shown: String::new(),
            fingerprint: WHOLE_MONITOR_FINGERPRINT.to_string(),
            labels: Map::new(),
            name: PartName::Whole,
            row: None,
        }
    }

    fn series(&self) -> SeriesOfCheck {
        SeriesOfCheck {
            fingerprint: self.fingerprint.clone(),
            labels: self.labels.clone(),
            context: None,
        }
    }
}

/// The disks of a server, each as its agent named it.
fn disks(check: &Value) -> Vec<CheckedPart> {
    let words = PartWords {
        heading: "Disk",
        value_kind: "disk",
        unit: Some("%"),
    };
    let mut seen = HashSet::new();
    let [of, list] = DISKS_OF_CHECK;
    listed(check, of, list)
        .iter()
        .filter_map(|disk| disk.get("diskPath").and_then(Value::as_str))
        .map(str::trim)
        .filter(|path| !path.is_empty() && seen.insert(*path))
        .map(|path| {
            let labels =
                Map::from_iter([("diskPath".to_string(), Value::String(path.to_string()))]);
            CheckedPart::new(
                &words,
                PartName::Disk(path.to_string()),
                path.to_string(),
                "Disk Usage (in %)".to_string(),
                labels,
            )
        })
        .collect()
}

/// The list called `list` in the part of a check called `of`.
fn listed<'a>(check: &'a Value, of: &str, list: &str) -> &'a [Value] {
    let entries = check.get(of).and_then(|of| of.get(list));
    let entries = entries.and_then(Value::as_array);
    entries.map(Vec::as_slice).unwrap_or_default()
}

/// What the "*" of a filter stands for on a monitor of this type; `None` for a filter without one.
fn every_one_of(monitor_type: &str, filter: &Map<String, Value>) -> Option<EveryOne> {
    if monitor_type == monitor_type::NETWORK_DEVICE {
        return every_one_of_device(filter);
    }
    let path = filter
        .get("serverMonitorOptions")
        .and_then(|options| options.get("diskPath"))
        .and_then(Value::as_str);
    let is_on_every_disk = text_of(filter, "checkOn") == extra_check_on::DISK_USAGE_PERCENT
        && path.map(str::trim) == Some("*");
    is_on_every_disk.then_some(EveryOne::Disk)
}

/// The filters of a criteria: those that open its records, or those of its recovery condition.
struct AskedFilters<'a> {
    condition: &'a str,
    /// Each with what its "*" stands for.
    filters: Vec<(&'a Map<String, Value>, Option<EveryOne>)>,
}

impl<'a> AskedFilters<'a> {
    fn of(
        monitor_type: &str,
        criteria: &'a Map<String, Value>,
        [filters, condition]: [&str; 2],
    ) -> Self {
        let filters = criteria.get(filters).and_then(Value::as_array);
        let filters = filters.into_iter().flatten().filter_map(Value::as_object);
        Self {
            condition: text_of(criteria, condition),
            filters: filters
                .map(|filter| (filter, every_one_of(monitor_type, filter)))
                .collect(),
        }
    }
}

/// What a criteria asks of the parts and of the whole.
struct AskedOfParts<'a> {
    criteria: &'a Map<String, Value>,
    to_open: AskedFilters<'a>,
    to_recover: AskedFilters<'a>,
}

impl<'a> AskedOfParts<'a> {
    fn of(monitor_type: &str, criteria: &'a Map<String, Value>) -> Self {
        let filters = |keys| AskedFilters::of(monitor_type, criteria, keys);
        Self {
            criteria,
            to_open: filters(["filters", "filterCondition"]),
            to_recover: filters(["recoveryFilters", "recoveryFilterCondition"]),
        }
    }

    /// The kinds of parts it names with "*", each once.
    fn every_one(&self) -> Vec<&EveryOne> {
        let mut named: Vec<&EveryOne> = Vec::new();
        let filters = self.to_open.filters.iter().chain(&self.to_recover.filters);
        for every_one in filters.filter_map(|(_, every_one)| every_one.as_ref()) {
            if !named.contains(&every_one) {
                named.push(every_one);
            }
        }
        // The optics are in the ports: a criteria on both is judged port by port.
        if named.contains(&&EveryOne::Interface) {
            named.retain(|every_one| **every_one != EveryOne::Transceiver);
        }
        named
    }
}

/// Whether a criteria is judged part by part, whatever a check finds: it names some with "*".
pub(super) fn names_every_part(monitor_type: &str, criteria: &Map<String, Value>) -> bool {
    !AskedOfParts::of(monitor_type, criteria)
        .every_one()
        .is_empty()
}

/// The parts that a check found, of each kind that a criteria of the step names.
struct PartsOfCheck {
    lists: Vec<(EveryOne, Vec<CheckedPart>)>,
}

impl PartsOfCheck {
    fn read(check: &Value, asked: &[AskedOfParts<'_>]) -> Self {
        let mut lists: Vec<(EveryOne, Vec<CheckedPart>)> = Vec::new();
        for every_one in asked.iter().flat_map(AskedOfParts::every_one) {
            if lists.iter().any(|(read, _)| read == every_one) {
                continue;
            }
            let walk = check.get("snmpResponse");
            let parts = match every_one {
                EveryOne::Disk => disks(check),
                EveryOne::Interface => ports(walk, &INTERFACES),
                EveryOne::Transceiver => ports(walk, &TRANSCEIVERS),
                EveryOne::RowOf(table) => rows_of_table(walk, table),
            };
            lists.push((every_one.clone(), parts));
        }
        Self { lists }
    }

    /// The parts a criteria is judged on; `None` for one that names no "every one", which judges
    /// the server or device as a whole.
    fn of(&self, asked: &AskedOfParts<'_>) -> Option<Vec<&CheckedPart>> {
        let named = asked.every_one();
        let lists = named.iter().filter_map(|every_one| {
            let mut lists = self.lists.iter();
            lists.find(|(read, _)| read == *every_one)
        });
        let parts = lists.flat_map(|(_, parts)| parts).collect();
        (!named.is_empty()).then_some(parts)
    }
}

/// The entries of a list by the names that filters find them under.
struct ByName<'a, N> {
    entries: &'a [Value],
    named: HashMap<N, Vec<usize>>,
}

impl<'a, N: std::hash::Hash + Eq> ByName<'a, N> {
    fn new(entries: &'a [Value], names_of: impl Fn(&Value) -> Vec<N>) -> Self {
        let mut named: HashMap<N, Vec<usize>> = HashMap::new();
        for (at, entry) in entries.iter().enumerate() {
            for name in names_of(entry) {
                let places = named.entry(name).or_default();
                if places.last() != Some(&at) {
                    places.push(at);
                }
            }
        }
        Self { entries, named }
    }

    /// Those that `name` names, in the order of the list.
    fn named(&self, name: &N) -> impl Iterator<Item = &'a Value> + '_ {
        let places = self.named.get(name).into_iter().flatten();
        places.filter_map(|at| self.entries.get(*at))
    }
}

/// The check as one part sees it: of the lists that the parts are in, it has only what a filter
/// finds under the name of the part. All else is there once for all of them.
struct PartView<'a> {
    view: Value,
    disks: ByName<'a, String>,
    interfaces: ByName<'a, String>,
    transceivers: ByName<'a, String>,
    tables: Vec<(&'a Value, ByName<'a, NameOfRow>)>,
}

/// The part of a check that has a list of parts, and what the list is called in it.
type ListOfParts<'a> = [&'a str; 2];
const DISKS_OF_CHECK: ListOfParts<'static> = ["basicInfrastructureMetrics", "diskMetrics"];
const INTERFACES_OF_CHECK: ListOfParts<'static> = ["snmpResponse", "interfaces"];
const TRANSCEIVERS_OF_CHECK: ListOfParts<'static> = ["snmpResponse", "transceivers"];
const TABLES_OF_CHECK: ListOfParts<'static> = ["snmpResponse", "tables"];

impl<'a> PartView<'a> {
    fn new(check: &'a Value) -> Self {
        let entries = |[of, list]: ListOfParts<'_>| listed(check, of, list);
        let of_disk = |disk: &Value| {
            let path = disk.get("diskPath").and_then(Value::as_str);
            let path = path.map(str::trim).filter(|path| !path.is_empty());
            path.map(|path| normalize_disk_path(Some(path)))
                .into_iter()
                .collect()
        };
        let of_port = |port: &Value| names_of_interface(port).collect();
        let tables = entries(TABLES_OF_CHECK).iter().map(|table| {
            let rows = table.get("rows").and_then(Value::as_array);
            let rows = rows.map(Vec::as_slice).unwrap_or_default();
            (table, ByName::new(rows, names_of_table_row))
        });
        Self {
            view: without_parts(check),
            disks: ByName::new(entries(DISKS_OF_CHECK), of_disk),
            interfaces: ByName::new(entries(INTERFACES_OF_CHECK), of_port),
            transceivers: ByName::new(entries(TRANSCEIVERS_OF_CHECK), of_port),
            tables: tables.collect(),
        }
    }

    fn of(&mut self, part: &PartName) -> &Value {
        match part {
            PartName::Whole => {}
            PartName::Disk(path) => {
                // The first of them is the one a filter finds.
                let path = normalize_disk_path(Some(path));
                let disk = self.disks.named(&path).take(1).cloned().collect();
                self.list(DISKS_OF_CHECK, disk);
            }
            PartName::Port(name) => {
                let name = name.trim().to_lowercase();
                let port = self.interfaces.named(&name).cloned().collect();
                let optic = self.transceivers.named(&name).cloned().collect();
                self.list(INTERFACES_OF_CHECK, port);
                self.list(TRANSCEIVERS_OF_CHECK, optic);
            }
            PartName::Row { table, row } => {
                let key = normalize_table_key(table);
                let is_wanted = |(table, _): &&(&Value, ByName<'_, NameOfRow>)| {
                    let own = table.get("key").and_then(Value::as_str);
                    normalize_table_key(own.unwrap_or_default()) == key
                };
                let table = self.tables.iter().find(is_wanted).map(|(table, rows)| {
                    let rows = NameOfRow::of_scope(row).map(|row| rows.named(&row).cloned());
                    let rows = rows.into_iter().flatten().collect();
                    let entries = table.as_object().into_iter().flatten();
                    let others = entries.filter(|(key, _)| *key != "rows");
                    let others = others.map(|(key, value)| (key.clone(), value.clone()));
                    let rows = ("rows".to_string(), Value::Array(rows));
                    others.chain([rows]).collect::<Value>()
                });
                self.list(TABLES_OF_CHECK, table.into_iter().collect());
            }
        }
        &self.view
    }

    fn list(&mut self, [of, list]: ListOfParts<'_>, parts: Vec<Value>) {
        if let Some(Value::Object(of)) = self.view.get_mut(of) {
            of.insert(list.to_string(), Value::Array(parts));
        }
    }
}

/// A check without the lists of its parts.
fn without_parts(check: &Value) -> Value {
    let without_lists = |of: &str, value: &Value| {
        let Some(entries) = value.as_object() else {
            return value.clone();
        };
        let is_list = |list: &str, entries: &Value| {
            let lists = [
                DISKS_OF_CHECK,
                INTERFACES_OF_CHECK,
                TRANSCEIVERS_OF_CHECK,
                TABLES_OF_CHECK,
            ];
            entries.is_array() && lists.contains(&[of, list])
        };
        let others = entries.iter().filter(|(key, value)| !is_list(key, value));
        others
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    };
    let entries = check.as_object().into_iter().flatten();
    entries
        .map(|(key, value)| (key.clone(), without_lists(key, value)))
        .collect()
}

/// A list of filters, as it is judged for one part after the other.
struct JudgedFilters<'a> {
    asked: &'a AskedFilters<'a>,
    /// What was made of those that ask for something of the whole, once a part needed it.
    of_whole: Vec<Option<CheckJudgement>>,
}

impl<'a> JudgedFilters<'a> {
    fn new(asked: &'a AskedFilters<'a>) -> Self {
        Self {
            asked,
            of_whole: vec![None; asked.filters.len()],
        }
    }

    /// Judges the filters for `part`, those that are about it on its own view of the check.
    async fn judge(
        &mut self,
        input: &PerSeriesStepInput<'_>,
        criteria: &Map<String, Value>,
        part: &PartName,
        view: &Value,
    ) -> Result<JudgedCriteria, NotJudged> {
        let on = |response| AsyncCriteriaEvalInput {
            step_id: input.step_id,
            step_scope: input.step_scope,
            check: input.check,
            response,
            criteria,
            criteria_already_in_effect: false,
        };
        let mut judged = Vec::with_capacity(self.asked.filters.len());
        for ((filter, every_one), of_whole) in self.asked.filters.iter().zip(&mut self.of_whole) {
            let is_about_part = every_one.as_ref().is_some_and(|one| part.is_one_of(one));
            let judgement = if is_about_part {
                let filter = part.in_place_of_every_one(filter);
                judge_filter_async(input.ctx, &on(view), &filter).await?
            } else if let Some(known) = of_whole {
                known.clone()
            } else {
                let judgement = judge_filter_async(input.ctx, &on(input.response), filter).await?;
                of_whole.insert(judgement).clone()
            };
            judged.push((*filter, judgement));
        }
        Ok(sum_up(criteria, self.asked.condition, judged))
    }
}

/// Judges each criteria on every part it names with "*", and on the monitor as a whole when it
/// names none or the check found none: of a device that is offline no port is listed, and "a port
/// is down, or the device is offline" is met all the same. `found` is what the parts are read from.
pub(super) async fn judge_step_part_by_part(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
    found: &Value,
) -> Result<(), NotJudged> {
    let on_every_interface = Map::new();
    let interfaces = interfaces_with_utilization(input.response, &on_every_interface);
    let kept = input.ctx.series_reader;
    let series_reader = kept.map(|kept| ReadTogether::new(kept, interfaces));
    let ctx = AsyncJudgeContext {
        series_reader: series_reader
            .as_ref()
            .map(|reader| reader as &dyn MonitorSeriesReader),
        ..*input.ctx
    };
    let input = &PerSeriesStepInput {
        ctx: &ctx,
        ..*input
    };

    let mut criteria = criteria_of_step(input);
    let monitor_type = ctx.monitor.monitor_type;
    let asked: Vec<AskedOfParts<'_>> = criteria
        .iter()
        .map(|one| AskedOfParts::of(monitor_type, one.criteria))
        .collect();
    let parts = PartsOfCheck::read(found, &asked);

    let judged_now = criteria.iter().zip(&asked).filter(|(one, _)| one.is_active);
    let rows = rows_of_parts(
        judged_now
            .filter_map(|(_, asked)| parts.of(asked))
            .flatten(),
    );
    let rows = Some(rows).filter(|rows| !rows.is_empty());
    let context = request_context(ctx.monitor, input.step, input.response);
    let failure_cause = input.response.get("failureCause").and_then(Value::as_str);
    let whole = CheckedPart::whole_monitor();
    let mut view = PartView::new(input.response);
    let mut judged_count = 0_usize;
    for (judged, asked) in criteria.iter_mut().zip(&asked) {
        if !judged.is_active {
            continue;
        }
        let mut to_open = JudgedFilters::new(&asked.to_open);
        let mut to_recover = JudgedFilters::new(&asked.to_recover);
        let named = parts.of(asked);
        let has_no_part = named.as_ref().is_some_and(Vec::is_empty);
        let named = named.filter(|parts| !parts.is_empty());
        for part in named.unwrap_or_else(|| vec![&whole]) {
            judged_count += 1;
            if judged_count.is_multiple_of(PARTS_BETWEEN_TURNS) {
                tokio::task::yield_now().await;
            }
            let view = view.of(&part.name);
            let mut on_part = to_open
                .judge(input, asked.criteria, &part.name, view)
                .await?;
            if on_part.finding.is_none() && is_held(input, asked.criteria, &part.fingerprint) {
                let recovery = to_recover
                    .judge(input, asked.criteria, &part.name, view)
                    .await?;
                on_part.take_in_recovery(&recovery);
            }
            if on_part.has_recovered {
                judged.recovered.push(part.fingerprint.clone());
            }
            let hit = on_part.finding.as_ref().map(|finding| {
                let finding = named_finding(part.heading, &part.shown, finding);
                SeriesHit {
                    fingerprint: part.fingerprint.clone(),
                    labels: part.labels.clone(),
                    attributes: None,
                    context: None,
                    root_cause: render_root_cause(
                        judged.criteria,
                        &finding,
                        context.as_ref(),
                        failure_cause,
                    ),
                }
            });
            judged.add(on_part, hit);
        }
        // Met by something else that it asks for, it says nothing of the parts whose records are
        // open.
        judged.is_undecided |=
            has_no_part && !judged.hits.is_empty() && could_not_read_parts(input, judged.criteria);
    }
    let judged_on = |criteria: &Map<String, Value>| {
        let parts = parts.of(&AskedOfParts::of(monitor_type, criteria))?;
        Some(parts.into_iter().map(CheckedPart::series).collect())
    };
    write_down_series(input, out, criteria, rows, &judged_on, LeftOut::default());
    Ok(())
}

/// Whether a poll of a network device could not read something that the criteria asks for.
fn could_not_read_parts(input: &PerSeriesStepInput<'_>, criteria: &Map<String, Value>) -> bool {
    let filters = criteria.get("filters").and_then(Value::as_array);
    let mut filters = filters.into_iter().flatten().filter_map(Value::as_object);
    input.ctx.monitor.monitor_type == monitor_type::NETWORK_DEVICE
        && filters.any(|filter| why_not_read(input.response, filter).is_some())
}

/// The parts' rows of the Series card, each part once: a port and the optic in it are one series.
fn rows_of_parts<'a>(
    parts: impl Iterator<Item = &'a CheckedPart>,
) -> Vec<MonitorEvaluationSeriesRow> {
    let mut listed: HashSet<&str> = HashSet::new();
    parts
        .filter(|part| listed.insert(&part.fingerprint))
        .filter_map(|part| part.row.clone())
        .collect()
}

#[cfg(test)]
mod tests;

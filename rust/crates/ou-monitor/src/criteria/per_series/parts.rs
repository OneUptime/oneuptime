//! Judging the parts of a server or a network device one at a time: its disks, or its ports,
//! optics and table rows, which a criteria names all at once with "*".
//!
//! With "All", a part meets a criteria when all of it is true: the port is down, and the device
//! loses packets. With "Any", each filter opens records for what it is about ([`CountsFor`]): one
//! for each port that is down, and one for the device that loses packets.
//!
//! A walk reads up to 16,384 ports, and every one is judged. So that this takes time by their
//! number and not by its square, a part is judged on a check that lists nothing but itself
//! ([`PartView`]), what a criteria asks of the server or device as a whole is judged once for all
//! of them, and the earlier checks of all of them are read together ([`ReadTogether`]).

use super::device_parts::{every_one_of_device, ports, rows_of_table, INTERFACES, TRANSCEIVERS};
use super::*;
use crate::criteria_bands::what_filter_reads;
use crate::grouping::device_part_fingerprint;
use crate::retry_hints::opens_records;
use ou_domain_core::hooks::snmp_oid_validation::normalize_table_key;
use std::borrow::Cow;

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

impl EveryOne {
    /// Whether what one stands for is among what the other does: an optic is in a port.
    fn is_as(&self, other: &Self) -> bool {
        let is_port = |one: &Self| matches!(one, Self::Interface | Self::Transceiver);
        self == other || (is_port(self) && is_port(other))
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

    /// A filter of a criteria as it is asked of this part: one on every such part, of it alone.
    pub(super) fn as_asked_of<'f>(
        &self,
        monitor_type: &str,
        filter: &'f Map<String, Value>,
    ) -> Cow<'f, Map<String, Value>> {
        match every_one_of(monitor_type, filter) {
            Some(every_one) if self.is_one_of(&every_one) => {
                Cow::Owned(self.in_place_of_every_one(filter))
            }
            _ => Cow::Borrowed(filter),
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
        let fingerprint = device_part_fingerprint(&labels);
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

    /// What was found of this part, as its alert and its incident open with it. Words on several
    /// checks, or on ports that are all up, do not say which part it is: its name goes before
    /// them.
    fn reason_of(&self, finding: &str) -> String {
        if self.is_named_in(finding) {
            return finding.to_string();
        }
        let part = format!("{} {}", self.heading, self.shown);
        let part = FeedMarkdown::template(&["", " - "], &[MarkdownArg::Text(&part)]);
        format!("{}{finding}", part.as_str())
    }

    fn is_named_in(&self, finding: &str) -> bool {
        let name = match &self.name {
            PartName::Whole => return true,
            PartName::Disk(name) | PartName::Port(name) | PartName::Row { row: name, .. } => name,
        };
        // A port can be called "10", and a window can be 10 minutes long.
        let is_a_number = name.bytes().all(|byte| byte.is_ascii_digit());
        let name = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(name)]);
        let mut found = finding.match_indices(name.as_str());
        !is_a_number
            && found.any(|(at, name)| {
                let before = finding.get(..at).and_then(|text| text.chars().next_back());
                let after = finding.get(at + name.len()..);
                let after = after.and_then(|text| text.chars().next());
                let mut around = before.into_iter().chain(after);
                !around.any(char::is_alphanumeric)
            })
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

    /// Whether one of its filters is enough for it.
    fn is_met_by_any(&self) -> bool {
        self.to_open.condition == "Any"
    }

    /// The kinds of parts it opens records for: those it names with "*", each once.
    fn every_one(&self) -> Vec<&EveryOne> {
        let mut named: Vec<&EveryOne> = Vec::new();
        let filters = self.to_open.filters.iter();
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
                let name = name_as_key(name);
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

/// Which of the parts that a criteria is judged on a filter counts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountsFor {
    Each,
    /// Those that it is about.
    ItsParts,
    /// The server or device as a whole.
    Whole,
}

/// A filter of a criteria that is judged part by part.
struct FilterOnParts<'a> {
    filter: &'a Map<String, Value>,
    every_one: Option<&'a EveryOne>,
    counts_for: CountsFor,
    /// What it came to on the whole check, once that was asked.
    of_whole: Option<CheckJudgement>,
    /// What it came to on the first part that met it, or on the first of all.
    of_a_part: Option<CheckJudgement>,
}

impl FilterOnParts<'_> {
    fn is_about(&self, part: &PartName) -> bool {
        self.every_one.is_some_and(|one| part.is_one_of(one))
    }

    fn counts(&self, part: &PartName) -> bool {
        match self.counts_for {
            CountsFor::Each => true,
            CountsFor::ItsParts => self.is_about(part),
            CountsFor::Whole => matches!(part, PartName::Whole),
        }
    }

    fn keep_of_a_part(&mut self, judgement: &CheckJudgement) {
        let says_more = |kept: &CheckJudgement| judgement.is_met && !kept.is_met;
        if self.of_a_part.as_ref().is_none_or(says_more) {
            self.of_a_part = Some(judgement.clone());
        }
    }
}

/// A list of filters, as it is judged for one part after the other.
struct JudgedFilters<'a> {
    condition: &'a str,
    filters: Vec<FilterOnParts<'a>>,
    /// Whether the monitor's log shows those too that do not count for the part.
    shows_all: bool,
}

/// Which of the parts that a criteria is judged on one of its filters counts for.
type WhatCounts<'a> = &'a dyn Fn(&Map<String, Value>, Option<&EveryOne>) -> CountsFor;

impl<'a> JudgedFilters<'a> {
    /// The filters that open the records of a criteria, for `parts`. What one asks of parts that
    /// the check did not find counts for the server or device: that they could not be read.
    fn to_open(asked: &'a AskedOfParts<'a>, parts: &[&CheckedPart]) -> Self {
        let is_each = !asked.is_met_by_any() || parts.is_empty();
        let counts_for = |_: &Map<String, Value>, every_one: Option<&EveryOne>| match every_one {
            _ if is_each => CountsFor::Each,
            Some(every_one) if has_one_of(parts, every_one) => CountsFor::ItsParts,
            _ => CountsFor::Whole,
        };
        Self::new(&asked.to_open, &counts_for, true)
    }

    /// The filters of its recovery condition. With "Any", one that reads what the criteria opens
    /// records for counts for these: "the port is up" for a port that was down, "it loses no
    /// packets" for the device that did. One that reads something else counts for each record.
    fn to_recover(asked: &'a AskedOfParts<'a>) -> Self {
        let counts_for = |filter: &Map<String, Value>, every_one: Option<&EveryOne>| {
            let mut opening = asked.to_open.filters.iter();
            match every_one {
                _ if !asked.is_met_by_any() => CountsFor::Each,
                Some(every_one)
                    if opening.any(|(_, other)| {
                        other.as_ref().is_some_and(|other| other.is_as(every_one))
                    }) =>
                {
                    CountsFor::ItsParts
                }
                None if opening.any(|(other, of)| {
                    of.is_none() && what_filter_reads(other) == what_filter_reads(filter)
                }) =>
                {
                    CountsFor::Whole
                }
                _ => CountsFor::Each,
            }
        };
        Self::new(&asked.to_recover, &counts_for, false)
    }

    fn new(asked: &'a AskedFilters<'a>, counts_for: WhatCounts<'_>, shows_all: bool) -> Self {
        let filters = asked.filters.iter().map(|(filter, every_one)| {
            let every_one = every_one.as_ref();
            FilterOnParts {
                filter,
                every_one,
                counts_for: counts_for(filter, every_one),
                of_whole: None,
                of_a_part: None,
            }
        });
        Self {
            condition: asked.condition,
            filters: filters.collect(),
            shows_all,
        }
    }

    /// Judges the filters for `part`, those that are about it on its own view of the check. `None`
    /// when they ask nothing of it.
    async fn judge(
        &mut self,
        input: &PerSeriesStepInput<'_>,
        criteria: &Map<String, Value>,
        part: &PartName,
        view: &Value,
    ) -> Result<Option<JudgedCriteria>, NotJudged> {
        let asks_nothing =
            !self.filters.is_empty() && !self.filters.iter().any(|one| one.counts(part));
        if asks_nothing {
            return Ok(None);
        }
        let on = |response| AsyncCriteriaEvalInput {
            step_id: input.step_id,
            step_scope: input.step_scope,
            check: input.check,
            response,
            criteria,
            criteria_already_in_effect: false,
        };
        let shows_all = self.shows_all;
        // The filters that open the records get their words later, and only for the parts that the
        // log shows (`CriteriaOverSeries::explain`).
        let tells = !shows_all;
        let mut judged = Vec::with_capacity(self.filters.len());
        for one in &mut self.filters {
            let counts = one.counts(part);
            if !counts && !shows_all {
                continue;
            }
            let judgement = if one.is_about(part) {
                let filter = part.in_place_of_every_one(one.filter);
                let judgement = judge_one(input.ctx, &on(view), &filter, tells).await?;
                one.keep_of_a_part(&judgement);
                judgement
            } else if let Some(known) = one.of_a_part.as_ref().filter(|_| !counts) {
                known.clone()
            } else if let Some(known) = &one.of_whole {
                known.clone()
            } else {
                let on_whole = on(input.response);
                let judgement = judge_one(input.ctx, &on_whole, one.filter, tells).await?;
                one.of_whole.insert(judgement).clone()
            };
            judged.push(JudgedFilter {
                filter: one.filter,
                judgement,
                counts,
            });
        }
        Ok(Some(sum_up(criteria, self.condition, judged)))
    }

    /// Whether the server or device itself meets what is asked of it and not of one of its parts.
    /// `None` when nothing is.
    fn is_met_by_itself(&self) -> Option<bool> {
        let of_itself = self.filters.iter().filter(|one| one.every_one.is_none());
        let is_met = |one: &FilterOnParts<'_>| one.of_whole.as_ref().is_some_and(|one| one.is_met);
        let met: Vec<bool> = of_itself.map(is_met).collect();
        let is_met = match self.condition {
            "Any" => met.contains(&true),
            _ => !met.contains(&false),
        };
        (!met.is_empty()).then_some(is_met)
    }
}

/// What a filter comes to on the check as `on` has it. `tells`: with what it found, where its
/// judge says nothing of that.
async fn judge_one(
    ctx: &AsyncJudgeContext<'_>,
    on: &AsyncCriteriaEvalInput<'_>,
    filter: &Map<String, Value>,
    tells: bool,
) -> Result<CheckJudgement, NotJudged> {
    let judgement = judge_filter_async(ctx, on, filter).await?;
    if !tells {
        return Ok(judgement);
    }
    let said = in_words(
        ctx,
        on.response,
        filter,
        judgement.is_met,
        judgement.message,
    );
    Ok(CheckJudgement {
        message: Some(said),
        ..judgement
    })
}

/// Whether one of `parts` is what the "*" of a filter stands for.
fn has_one_of(parts: &[&CheckedPart], every_one: &EveryOne) -> bool {
    parts.iter().any(|part| part.name.is_one_of(every_one))
}

/// Judges each criteria on every part it names with "*", and on the monitor as a whole when it
/// asks something of that, names no part or the check found none: of a device that is offline no
/// port is listed, and "a port is down, or the device is offline" is met all the same. `found` is
/// what the parts are read from.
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
        let named = parts.of(asked).unwrap_or_default();
        let mut every_one = asked.every_one().into_iter();
        let lacks_parts = every_one.any(|every_one| !has_one_of(&named, every_one));
        let mut to_open = JudgedFilters::to_open(asked, &named);
        let mut to_recover = JudgedFilters::to_recover(asked);
        // The parts come first: they say what the log shows of the filters on them.
        let whole = (named.is_empty() || asked.is_met_by_any()).then_some(&whole);
        for part in named.into_iter().chain(whole) {
            judged_count += 1;
            if judged_count.is_multiple_of(PARTS_BETWEEN_TURNS) {
                tokio::task::yield_now().await;
            }
            let view = view.of(&part.name);
            let on_part = to_open.judge(input, asked.criteria, &part.name, view);
            let Some(mut on_part) = on_part.await? else {
                continue;
            };
            if on_part.finding.is_none() && acts_on(input, asked.criteria, part) {
                let recovery = to_recover.judge(input, asked.criteria, &part.name, view);
                // Without a condition for it, it is over once the filters no longer match.
                if let Some(recovery) = recovery.await? {
                    on_part.take_in_recovery(&recovery);
                }
            }
            if on_part.has_recovered {
                judged.recovered.push(part.fingerprint.clone());
            }
            judged
                .explain(input, input.response, &part.name, &mut on_part)
                .await;
            let why = |finding: &str| {
                let finding = named_finding(part.heading, &part.shown, finding);
                render_root_cause(asked.criteria, &finding, context.as_ref(), failure_cause)
            };
            if judged.root_cause.is_none() {
                judged.root_cause = on_part.finding.as_deref().map(why);
            }
            let hit = on_part.finding.as_ref().map(|finding| SeriesHit {
                fingerprint: part.fingerprint.clone(),
                labels: part.labels.clone(),
                attributes: None,
                context: None,
                // The server or device itself is no part of what is watched, but all of it.
                root_cause: match part.name {
                    PartName::Whole => why(finding),
                    _ => part.reason_of(finding),
                },
            });
            judged.add(on_part, hit);
        }
        // Met by something else that it asks for, it says nothing of the parts whose records are
        // open.
        judged.is_undecided |=
            lacks_parts && !judged.hits.is_empty() && could_not_read_parts(input, judged.criteria);
        judged.is_met_by_itself = to_open.is_met_by_itself();
    }
    let judged_on = |criteria: &Map<String, Value>| {
        let parts = parts.of(&AskedOfParts::of(monitor_type, criteria))?;
        Some(parts.into_iter().map(CheckedPart::series).collect())
    };
    write_down_series(input, out, criteria, rows, &judged_on, LeftOut::default());
    Ok(())
}

/// Whether a criteria that was met by a part, or by the server or device itself, acts on it until
/// it meets the recovery condition. One that opens no records leaves the status only, which may be
/// from others: those behind it are known by name.
fn acts_on(
    input: &PerSeriesStepInput<'_>,
    criteria: &Map<String, Value>,
    part: &CheckedPart,
) -> bool {
    let behind = input.ctx.criteria_in_effect;
    let behind = behind.map(CriteriaInEffect::series_behind_status);
    let is_from_others = !opens_records(criteria)
        && behind.is_some_and(|all| !all.is_empty() && !all.contains(&part.fingerprint));
    !is_from_others && is_held(input, criteria, &part.fingerprint)
}

/// Whether the check could not read something that the criteria asks for.
fn could_not_read_parts(input: &PerSeriesStepInput<'_>, criteria: &Map<String, Value>) -> bool {
    let monitor_type = input.ctx.monitor.monitor_type;
    let filters = criteria.get("filters").and_then(Value::as_array);
    let mut filters = filters.into_iter().flatten().filter_map(Value::as_object);
    filters.any(|filter| why_not_read(monitor_type, input.response, filter).is_some())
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

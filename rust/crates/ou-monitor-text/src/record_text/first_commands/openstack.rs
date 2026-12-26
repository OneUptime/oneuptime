//! The first commands about a part of an OpenStack cloud, from the table of all kinds of them.
//! Its rows and how they are read are told where they are written: `OPENSTACK_FIRST_COMMANDS`
//! in `Common/Types/OpenStack/OpenStackFirstCommands.ts`. `OpenStackFirstCommands.test.ts`
//! writes it here as JSON, with what it says for every template
//! (`tests/fixtures/openstack_first_commands.json`).

use super::{quoted, MetricRead, Series};
use ou_config::js;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// The groups of rows: the first with a command for a series gives its own. The file is part
/// of this crate: the tests read it.
static GROUPS: LazyLock<Vec<Vec<Part>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../openstack_first_commands.json")).unwrap_or_default()
});

/// One kind of part, by what tells it from the others.
#[derive(Deserialize)]
struct Part {
    /// The metrics read for it. Without them, its labels alone tell it.
    metrics: Option<Vec<String>>,
    /// The values that each label may have.
    #[serde(default, rename = "where")]
    labels: BTreeMap<String, Vec<String>>,
    commands: Vec<Command>,
}

#[derive(Deserialize)]
struct Command {
    purpose: String,
    command: String,
}

impl Part {
    /// Whether a series is of this kind: by a metric its check reads, and by what its labels say
    /// or else the query of that metric asks for.
    fn is_of(&self, series: &Map<String, Value>, reads: &[MetricRead<'_>]) -> bool {
        let holds = |asked: Option<&Map<String, Value>>| {
            self.labels.iter().all(|(label, values)| {
                let under_resource = format!("resource.{label}");
                let said = [
                    series.get(label),
                    series.get(&under_resource),
                    asked.and_then(|asked| asked.get(label)),
                ];
                let said = said.into_iter().flatten().find(|value| !value.is_null());
                let said = said.and_then(Value::as_str);
                values.iter().any(|value| is_asked_for(value, said))
            })
        };
        match &self.metrics {
            None => holds(None),
            Some(metrics) => reads.iter().any(|read| {
                let is_read = |metric: &String| is_asked_for(metric, Some(read.metric));
                metrics.iter().any(is_read) && holds(read.attributes)
            }),
        }
    }
}

/// Whether `value` is what a row asks for: that text, or one that starts with it when it ends in
/// `*`. An empty text asks for none.
fn is_asked_for(asked: &str, value: Option<&str>) -> bool {
    match asked.strip_suffix('*') {
        Some(start) => value.is_some_and(|value| value.starts_with(start)),
        None => value.unwrap_or_default() == asked,
    }
}

impl Series<'_> {
    /// The `openstack` CLI asks one region at a time, and the caller's may be another.
    pub(super) fn openstack(&mut self, reads: &[MetricRead<'_>]) {
        let labels = self.labels;
        let region = self.argument(&["openstack.region.name"]);
        for parts in GROUPS.iter() {
            for part in parts.iter().filter(|part| part.is_of(labels, reads)) {
                for Command { purpose, command } in &part.commands {
                    let Some(mut command) = self.filled(command) else {
                        continue;
                    };
                    if let (Some(region), Some(asked)) =
                        (&region, command.strip_prefix("openstack "))
                    {
                        command = format!("openstack --os-region-name {region} {asked}");
                    }
                    if self.commands.iter().all(|(_, other)| *other != command) {
                        self.add(purpose, command);
                    }
                }
            }
            if !self.commands.is_empty() {
                return;
            }
        }
    }

    /// A command of the table with the series' own values in it, or nothing when the series does
    /// not have one that it needs.
    fn filled(&self, command: &str) -> Option<String> {
        let mut written = String::new();
        let mut rest = command;
        while let Some((before, after)) = rest.split_once(['[', '{']) {
            written.push_str(before);
            let may_be_left_out = rest[before.len()..].starts_with('[');
            let end = if may_be_left_out { ']' } else { '}' };
            let (named, after) = after.split_once(end)?;
            if may_be_left_out {
                written.push_str(&self.filled(named).unwrap_or_default());
            } else {
                written.push_str(&self.named(named)?);
            }
            rest = after;
        }
        written.push_str(rest);
        Some(written)
    }

    /// What a command names: `short hostname`, or the first of `router_id|id` that the series has.
    fn named(&self, name: &str) -> Option<String> {
        let Some(label) = name.strip_prefix("short ") else {
            return self.argument(&name.split('|').collect::<Vec<_>>());
        };
        let host = short_host_name(self.label(&[label]).as_deref());
        (!host.is_empty()).then(|| quoted(&host))
    }
}

/// `getOpenStackShortHostName`: Nova names a service by its short host name and a hypervisor
/// by its full one, so `compute-01` and `compute-01.example.internal` are one machine. An
/// address (digits and dots, or anything with a colon) is left whole.
pub fn short_host_name(host_name: Option<&str>) -> String {
    let name = js::trim(host_name.unwrap_or(""));
    let is_ipv4 = !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.');
    if is_ipv4 || name.contains(':') {
        return name.to_string();
    }
    match name.find('.') {
        Some(dot) if dot > 0 => name[..dot].to_string(),
        _ => name.to_string(),
    }
}

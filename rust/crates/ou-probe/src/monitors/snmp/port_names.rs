//! The ports of a device by the names that go for them elsewhere on it.

use super::*;
use std::collections::BTreeSet;

/// Port types that a device spells out in one place and shortens in another: Cisco's optic is in
/// "TenGigabitEthernet1/1/1", and its port is called "Te1/1/1".
const SHORT_TYPES: [(&str, &str); 19] = [
    ("fourhundredgige", "fh"),
    ("twohundredgige", "th"),
    ("hundredgigabitethernet", "hu"),
    ("hundredgige", "hu"),
    ("fiftygigabitethernet", "fi"),
    ("fiftygige", "fi"),
    ("fortygigabitethernet", "fo"),
    ("fortygige", "fo"),
    ("twentyfivegigabitethernet", "twe"),
    ("twentyfivegige", "twe"),
    ("tengigabitethernet", "te"),
    ("tengige", "te"),
    ("fivegigabitethernet", "fi"),
    ("twogigabitethernet", "tw"),
    ("appgigabitethernet", "ap"),
    ("gigabitethernet", "gi"),
    ("fastethernet", "fa"),
    ("ethernet", "et"),
    ("eth", "et"),
];

/// All names of a port, the one it is called by first.
pub(super) fn names_of(port: &SnmpInterface) -> impl Iterator<Item = &str> {
    let more = [&port.description, &port.alias].into_iter().flatten();
    std::iter::once(&port.name).chain(more).map(String::as_str)
}

/// One spelling for all the ways a port is named.
fn spelling_of(name: &str) -> String {
    let name: String = name.split_whitespace().collect::<String>().to_lowercase();
    let number = name.find(|c: char| c.is_ascii_digit());
    let (spelled_out, number) = name.split_at(number.unwrap_or(name.len()));
    let spelled_out = spelled_out.strip_suffix('-').unwrap_or(spelled_out);
    match SHORT_TYPES.iter().find(|(long, _)| *long == spelled_out) {
        Some((_, short)) if !number.is_empty() => format!("{short}{number}"),
        _ => name,
    }
}

/// The ports that a poll found.
pub(super) struct PortNames {
    ports: BTreeSet<u32>,
    by_name: BTreeMap<String, u32>,
}

impl PortNames {
    pub(super) fn of(ports: &[SnmpInterface]) -> Self {
        let mut by_name = BTreeMap::new();
        for port in ports {
            for name in names_of(port)
                .map(spelling_of)
                .filter(|name| !name.is_empty())
            {
                by_name.entry(name).or_insert(port.interface_index);
            }
        }
        Self {
            ports: ports.iter().map(|port| port.interface_index).collect(),
            by_name,
        }
    }

    pub(super) fn has(&self, port: u32) -> bool {
        self.ports.contains(&port)
    }

    /// The port that a text names: with all of it, with its last word after "for" ("Xcvr for
    /// Ethernet1"), or with its first word ("Gi1/0/52 Module Temperature Sensor").
    pub(super) fn named_in(&self, text: &str) -> Option<u32> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let after_for = match words[..] {
            [.., word, name] if word.eq_ignore_ascii_case("for") => Some(name),
            _ => None,
        };
        let names = [Some(text), after_for, words.first().copied()];
        names
            .into_iter()
            .flatten()
            .find_map(|name| self.named(name))
    }

    /// The port of this name, or the first of those that a cage is split into: the optic of
    /// "Ethernet49" is in "Ethernet49/1" to "Ethernet49/4".
    fn named(&self, name: &str) -> Option<u32> {
        let name = spelling_of(name);
        if name.is_empty() {
            return None;
        }
        self.by_name.get(&name).copied().or_else(|| {
            let split = format!("{name}/");
            let ports = self.by_name.range(split.clone()..);
            let ports = ports.map_while(|(name, port)| Some((name.strip_prefix(&split)?, port)));
            // By their numbers: 2 comes before 10.
            let number = |name: &str| -> Vec<Option<u32>> {
                name.split('/').map(|number| number.parse().ok()).collect()
            };
            ports
                .min_by_key(|(name, _)| number(name))
                .map(|(_, port)| *port)
        })
    }
}

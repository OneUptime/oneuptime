//! The `clouds.yaml` the OpenStack agent's exporter reads: which clouds it holds, and which of
//! them the AI agent takes.

use super::connection::AI_OPENSTACK_CLOUD_ENV;
use ou_config::EnvSource;
use std::collections::HashMap;
use std::rc::Rc;
use std::str::Chars;
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

/// The entries the exporter reads, written `[RegionOne,RegionTwo]`.
const OPENSTACK_EXPORTER_CLOUDS_ENV: &str = "OPENSTACK_EXPORTER_CLOUDS";

/// How deep the lists and maps of a file may lie within each other: a `clouds.yaml` needs four.
const MAX_DEPTH: usize = 64;

/// How much a map may take over from others (`<<: *defaults`).
const MAX_MERGED_ENTRIES: usize = 100;

/// One cloud's entry, as far as the agent reads it. What is empty in the file is not in here.
#[derive(Clone, Default)]
pub(super) struct CloudsYamlEntry {
    pub(super) name: String,
    /// `region_name`, `interface`, `verify`, each as it is written.
    pub(super) fields: HashMap<String, String>,
    /// What stands below `auth`: a password among it.
    pub(super) auth: HashMap<String, String>,
}

/// A text, a map or a list.
#[derive(Default)]
struct Node {
    /// `None` for one that is empty or `null`, and for a map and a list.
    text: Option<String>,
    /// What a map holds under each key. A key that is there twice counts as it was written last.
    entries: Vec<(String, Rc<Node>)>,
    /// How many maps lie within each other here.
    height: usize,
}

impl Node {
    fn get(&self, key: &str) -> Option<&Node> {
        let found = self.entries.iter().rev().find(|(name, _)| name == key);
        found.map(|(_, node)| node.as_ref())
    }

    /// Those of its entries that are texts.
    fn texts(&self) -> HashMap<String, String> {
        self.entries
            .iter()
            .filter_map(|(key, node)| Some((key.clone(), node.text.clone()?)))
            .collect()
    }
}

/// Reads a file's first document. A value stays as it is written, so a password of digits is no
/// number.
struct Reader<'a> {
    parser: Parser<Chars<'a>>,
    /// What an alias (`*name`) can stand for.
    anchors: HashMap<usize, Rc<Node>>,
}

impl Reader<'_> {
    /// The next event, or what is wrong with the file. That does not quote it: it holds secrets.
    fn event(&mut self) -> Result<Event, String> {
        match self.parser.next_token() {
            Ok((event, _)) => Ok(event),
            Err(err) => Err(format!("clouds.yaml line {} is not YAML the agent can read: {}. Write the file as the OpenStack agent's README shows.", err.marker().line(), err.info())),
        }
    }

    /// The document, `None` when there is none.
    fn document(&mut self) -> Result<Option<Rc<Node>>, String> {
        loop {
            match self.event()? {
                Event::StreamEnd => return Ok(None),
                Event::Nothing | Event::StreamStart | Event::DocumentStart => {}
                event => return self.node(event, 0).map(Some),
            }
        }
    }

    /// What comes next in a map or a list, `None` at its end.
    fn part(&mut self, depth: usize) -> Result<Option<Rc<Node>>, String> {
        match self.event()? {
            Event::MappingEnd | Event::SequenceEnd | Event::StreamEnd => Ok(None),
            event => self.node(event, depth + 1).map(Some),
        }
    }

    /// What starts with `event`.
    fn node(&mut self, event: Event, depth: usize) -> Result<Rc<Node>, String> {
        if depth > MAX_DEPTH {
            return Err("clouds.yaml holds more lists and maps within each other than the agent reads. Write the file as the OpenStack agent's README shows.".to_string());
        }
        let mut node = Node::default();
        let anchor = match event {
            Event::Alias(anchor) => {
                return Ok(self.anchors.get(&anchor).cloned().unwrap_or_default());
            }
            Event::Scalar(text, style, anchor, _) => {
                let is_null = style == TScalarStyle::Plain
                    && matches!(text.as_str(), "~" | "null" | "Null" | "NULL");
                node.text = (!is_null && !text.is_empty()).then_some(text);
                anchor
            }
            Event::SequenceStart(anchor, _) => {
                while self.part(depth)?.is_some() {}
                anchor
            }
            Event::MappingStart(anchor, _) => {
                node = self.map(depth)?;
                anchor
            }
            _ => 0,
        };
        let node = Rc::new(node);
        if anchor > 0 {
            self.anchors.insert(anchor, Rc::clone(&node));
        }
        Ok(node)
    }

    /// The entries of a map, up to its end. What a merge key (`<<`) brings along counts less than
    /// what the map says itself.
    fn map(&mut self, depth: usize) -> Result<Node, String> {
        let mut merged: Vec<(String, Rc<Node>)> = Vec::new();
        let mut own: Vec<(String, Rc<Node>)> = Vec::new();
        while let Some(key) = self.part(depth)? {
            let value = self.part(depth)?.unwrap_or_default();
            let key = key.text.clone().unwrap_or_default();
            // Maps that aliases stack higher than a file needs are left out.
            if value.height > MAX_DEPTH {
                continue;
            }
            if key == "<<" {
                let room = MAX_MERGED_ENTRIES.saturating_sub(merged.len());
                merged.extend(value.entries.iter().take(room).cloned());
            } else {
                own.push((key, value));
            }
        }
        merged.append(&mut own);
        Ok(Node {
            text: None,
            height: 1 + merged
                .iter()
                .map(|(_, node)| node.height)
                .max()
                .unwrap_or(0),
            entries: merged,
        })
    }
}

/// The clouds of a `clouds.yaml`, in the order they stand there.
pub(super) fn parse_clouds_yaml(text: &str) -> Result<Vec<CloudsYamlEntry>, String> {
    let mut reader = Reader {
        parser: Parser::new_from_str(text.trim_start_matches('\u{feff}')),
        anchors: HashMap::new(),
    };
    let document = reader.document()?.unwrap_or_default();
    let clouds = document
        .get("clouds")
        .ok_or("clouds.yaml has no \"clouds:\" section.")?;
    let entries = clouds.entries.iter().map(|(name, cloud)| CloudsYamlEntry {
        name: name.clone(),
        fields: cloud.texts(),
        auth: cloud.get("auth").map(Node::texts).unwrap_or_default(),
    });
    Ok(entries.collect())
}

/// The entry the agent reads: the one that is named for it, else the first of those the exporter
/// reads, else the file's first.
pub(super) fn choose_cloud(
    entries: Vec<CloudsYamlEntry>,
    env: &EnvSource,
) -> Result<CloudsYamlEntry, String> {
    let place_of = |name: &str| entries.iter().position(|entry| entry.name == name);
    let place = match env.get_non_empty(AI_OPENSTACK_CLOUD_ENV) {
        Some(named) => place_of(&named).ok_or_else(|| {
            let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
            let names = if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            };
            format!("{AI_OPENSTACK_CLOUD_ENV}=\"{named}\" names no entry of clouds.yaml. It holds {names}.")
        })?,
        None => {
            let listed = env.get_non_empty(OPENSTACK_EXPORTER_CLOUDS_ENV);
            listed
                .unwrap_or_default()
                .trim_matches(['[', ']'])
                .split(',')
                .map(|name| name.trim().trim_matches(['"', '\'']))
                .find_map(place_of)
                .unwrap_or_default()
        }
    };
    entries
        .into_iter()
        .nth(place)
        .ok_or_else(|| "clouds.yaml holds no cloud.".to_string())
}

#[cfg(test)]
mod tests;

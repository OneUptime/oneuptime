//! The names of the objects in a bucket or container, as far as one content scan lists them. It
//! lists so many and no more, and the next one goes on after them. So that a folder seldom waits
//! until all that stand before it are listed, a scan that goes on looks into the folders as well.

use super::object_store::{
    describe_error, unread_extension_format, Listed, ObjectStoreListPage, ObjectStoreObject,
    ObjectStoreReader, LIST_PAGE_SIZE,
};
use chrono::{DateTime, Utc};
use ou_data_classifier::path_pattern::{object_extension, to_path_pattern};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};

/// Where the state of a bucket or container keeps how far its names are listed.
const LIST_KEY: &str = "list";
/// The requests a scan has beside those for the names it may list: archived objects fill pages too,
/// and are not counted.
const SPARE_REQUESTS: usize = 10;
/// Of the requests of a scan that goes on, one in so many looks into a folder.
const FOLDER_SHARE: usize = 4;
/// The most requests for one folder at a time, so that the others have their turn.
const MAX_REQUESTS_PER_FOLDER: usize = 3;
/// The most folders that wait for their turn, and the longest name one is kept by.
const MAX_WAITING_FOLDERS: usize = 200;
const MAX_FOLDER_NAME_LENGTH: usize = 512;

/// The objects of one path pattern.
pub(super) struct PatternGroup {
    /// The number of its container among those of the store.
    pub(super) container: usize,
    pub(super) pattern: String,
    pub(super) objects: Vec<ObjectStoreObject>,
    /// The number of the first of them that the scan did not choose, of those that are due.
    pub(super) cursor: usize,
    pub(super) picked: usize,
    /// Whether the scan came to one of them.
    pub(super) is_read: bool,
    unread_formats: Vec<String>,
}

impl PatternGroup {
    /// Whether the scan ended before it came to it, and had something to read of it.
    pub(super) fn is_left(&self) -> bool {
        !self.is_read && (self.picked > 0 || self.cursor < self.objects.len())
    }
}

fn by_recency(a: &ObjectStoreObject, b: &ObjectStoreObject) -> std::cmp::Ordering {
    let first = a.last_modified.map_or(-1, |dt| dt.timestamp_millis());
    let second = b.last_modified.map_or(-1, |dt| dt.timestamp_millis());
    second.cmp(&first).then_with(|| b.key.cmp(&a.key))
}

/// Whether the exclusions leave an object out, by its path in its container or by the one that
/// findings show, which begins with the container's name.
pub(super) fn is_object_excluded(
    container: &str,
    key: &str,
    normalized_exclusions: &[String],
) -> bool {
    let shown = format!("{container}{key}");
    normalized_exclusions
        .iter()
        .any(|prefix| key.starts_with(prefix) || shown.starts_with(prefix))
}

/// A name in the list of a bucket or container, and what its cloud goes on with after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NamePlace {
    name: String,
    token: String,
}

/// How far the scans are with the names of a bucket or container that holds more than one of them
/// lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ListTurns {
    /// The last name that is listed; none when the next scan begins with the first.
    after: Option<NamePlace>,
    /// The folders that wait to be looked into.
    folders: VecDeque<String>,
    /// How many scans it took to get there from the first name.
    scans: usize,
    /// How many it took the last time to get to the end.
    took: usize,
}

impl ListTurns {
    /// Those that a state keeps; none when its last scan listed every name.
    pub(super) fn read(state: Option<&Map<String, Value>>) -> Option<Self> {
        state
            .and_then(|state| state.get(LIST_KEY))
            .and_then(|kept| Self::deserialize(kept).ok())
    }

    pub(super) fn write_to(&self, state: &mut Map<String, Value>) {
        state.insert(LIST_KEY.to_string(), json!(self));
    }

    /// Whether the scans are between the first name and the last.
    pub(super) fn is_under_way(&self) -> bool {
        self.scans > 0
    }

    /// How many scans list all the names, as far as they know.
    pub(super) fn needed(&self) -> usize {
        self.took.max(self.scans.saturating_add(1))
    }
}

/// A run of names of which a scan listed every one.
struct NameRun {
    /// The folder that they stand in themselves; none for a run through all folders.
    folder: Option<String>,
    /// The name it begins after, and its last one; none where it begins with the first name there
    /// is, or goes on to the last.
    after: Option<String>,
    to: Option<String>,
}

impl NameRun {
    fn holds(&self, name: &str) -> bool {
        self.after.as_deref().is_none_or(|after| name > after)
            && self.to.as_deref().is_none_or(|to| name <= to)
            && self.folder.as_deref().is_none_or(|folder| {
                name.strip_prefix(folder)
                    .is_some_and(|name| !name.contains('/'))
            })
    }
}

/// What a scan listed of a bucket or container.
#[derive(Default)]
pub(super) struct ListedObjectGroups {
    pub(super) ordered: Vec<PatternGroup>,
    pub(super) listed_keys: HashSet<String>,
    runs: Vec<NameRun>,
    /// Whether it holds every name.
    pub(super) is_whole: bool,
    /// Whether the scan had the time, and nothing was refused.
    pub(super) is_complete: bool,
    /// The last name of the list; none when that is the last one there is.
    after: Option<NamePlace>,
    folders: VecDeque<String>,
}

impl ListedObjectGroups {
    /// Which of the objects read earlier are gone: those not listed where every name was.
    pub(super) fn is_gone(&self) -> impl Fn(&str) -> bool + '_ {
        move |key: &str| {
            !self.listed_keys.contains(key) && self.runs.iter().any(|run| run.holds(key))
        }
    }

    /// Where the next scan goes on, after one that began at `last`: behind these names, once each of
    /// their patterns `had_turns`. None when one scan lists every name.
    pub(super) fn next_turns(&self, last: Option<ListTurns>, had_turns: bool) -> Option<ListTurns> {
        if self.is_whole {
            return None;
        }
        let last = last.unwrap_or_default();
        let scans = last.scans.saturating_add(1);
        Some(match &self.after {
            _ if !had_turns => ListTurns { scans, ..last },
            None => ListTurns {
                took: scans,
                ..ListTurns::default()
            },
            Some(after) => ListTurns {
                after: Some(after.clone()),
                folders: self.folders.clone(),
                scans,
                took: last.took,
            },
        })
    }
}

/// The last name in a page: the clouds list objects and folders by name.
fn last_name(page: &ObjectStoreListPage) -> Option<String> {
    page.objects
        .iter()
        .map(|object| &object.key)
        .chain(&page.archived)
        .chain(&page.folders)
        .max()
        .cloned()
}

/// The list that a scan makes of a bucket or container.
struct NameList<'a> {
    reader: &'a dyn ObjectStoreReader,
    /// Its number among the containers of the store, and what stands before its names.
    container: usize,
    prefix: &'a str,
    exclusions: &'a [String],
    deadline: DateTime<Utc>,
    /// How many names it may still ask for, and in how many requests.
    names_left: usize,
    requests_left: usize,
    listed: usize,
    archived: usize,
    groups: BTreeMap<String, PatternGroup>,
    listed_keys: HashSet<String>,
    runs: Vec<NameRun>,
    is_complete: bool,
}

impl NameList<'_> {
    /// A page of the names in all folders, or of what stands in one, or the warning that says why
    /// there is none.
    async fn ask(
        &mut self,
        folder: Option<&str>,
        token: Option<&str>,
    ) -> Result<ObjectStoreListPage, String> {
        self.requests_left = self.requests_left.saturating_sub(1);
        let reader = self.reader;
        let max_keys = LIST_PAGE_SIZE.min(self.names_left).max(1);
        let left = (self.deadline - Utc::now()).to_std().unwrap_or_default();
        let answer = if left.is_zero() {
            None
        } else {
            let listed = folder.map_or(Listed::Under(""), Listed::In);
            let page = reader.list_objects(listed, token, max_keys);
            tokio::time::timeout(left, page).await.ok()
        };
        match answer {
            Some(Ok(page)) => Ok(page),
            Some(Err(err)) => Err(format!(
                "Could not list the objects of {}: {}",
                reader.description(),
                describe_error(&err)
            )),
            None => Err(format!(
                "The scan reached its time limit while listing {}, after {} objects.",
                reader.description(),
                self.listed
            )),
        }
    }

    fn take_in(&mut self, page: ObjectStoreListPage) {
        self.listed += page.objects.len();
        self.archived += page.archived.len();
        self.listed_keys.extend(page.archived);
        for object in page.objects {
            // One in a folder that the scan looked into may come again by its name.
            if object.key.is_empty()
                || object.key.ends_with('/')
                || object.size_in_bytes == 0
                || !self.listed_keys.insert(object.key.clone())
                || is_object_excluded(self.prefix, &object.key, self.exclusions)
            {
                continue;
            }
            let container = self.container;
            let pattern = format!("{}{}", self.prefix, to_path_pattern(&object.key));
            let group = self
                .groups
                .entry(pattern)
                .or_insert_with_key(|pattern| PatternGroup {
                    container,
                    pattern: pattern.clone(),
                    objects: Vec::new(),
                    cursor: 0,
                    picked: 0,
                    is_read: false,
                    unread_formats: Vec::new(),
                });
            let ext = object_extension(&object.key);
            if let Some(format) = unread_extension_format(&ext) {
                if !group.unread_formats.iter().any(|f| f == format) {
                    group.unread_formats.push(format.to_string());
                }
                continue;
            }
            group.objects.push(object);
        }
    }

    /// Looks into the folders that are `waiting`, or into the store itself when none is, in so many
    /// `requests`. Of the folders in one that differ by a date, a number or an ID, the last by name
    /// waits for its turn: that is the newest of most. Gives those that wait then.
    async fn look_into_folders(
        &mut self,
        mut waiting: VecDeque<String>,
        requests: usize,
        warn: &mut (dyn FnMut(String) + Send),
    ) -> VecDeque<String> {
        if waiting.is_empty() {
            waiting.push_back(String::new());
        }
        let mut left = requests;
        while left > 0 {
            let Some(folder) = waiting.pop_front() else {
                break;
            };
            let mut found: BTreeMap<String, String> = BTreeMap::new();
            let mut last = None;
            let mut token = None;
            for _ in 0..left.min(MAX_REQUESTS_PER_FOLDER) {
                left -= 1;
                // It counts as a page of names, whatever it holds.
                self.names_left = self.names_left.saturating_sub(LIST_PAGE_SIZE);
                let page = match self.ask(Some(&folder), token.as_deref()).await {
                    Ok(page) => page,
                    Err(why) => {
                        self.is_complete = false;
                        warn(why);
                        return waiting;
                    }
                };
                for name in &page.folders {
                    if name.len() <= MAX_FOLDER_NAME_LENGTH
                        && !is_object_excluded(self.prefix, name, self.exclusions)
                    {
                        let of_its_kind = found.entry(to_path_pattern(name)).or_default();
                        if *name > *of_its_kind {
                            of_its_kind.clone_from(name);
                        }
                    }
                }
                last = last_name(&page).or(last);
                token = page.next_token.clone();
                self.take_in(page);
                if token.is_none() {
                    break;
                }
            }
            self.runs.push(NameRun {
                folder: Some(folder),
                after: None,
                to: token.map(|_| last.unwrap_or_default()),
            });
            waiting.extend(found.into_values());
            waiting.truncate(MAX_WAITING_FOLDERS);
        }
        waiting
    }

    /// Lists the names after `place`, or from the first one on, as many as it may still ask for.
    /// Gives whether that is every name there is, and the last one of the list, or none when that is
    /// the last there is.
    async fn go_on_by_name(
        &mut self,
        mut place: Option<NamePlace>,
        warn: &mut (dyn FnMut(String) + Send),
    ) -> (bool, Option<NamePlace>) {
        let known = self.listed + self.archived;
        let token = place.as_ref().map(|place| place.token.clone());
        let mut answer = self.ask(None, token.as_deref()).await;
        if answer.is_err() && place.is_some() && Utc::now() < self.deadline {
            // Its cloud may not know the place any more, and lists them from the first one on.
            if let Ok(page) = self.ask(None, None).await {
                answer = Ok(page);
                place = None;
            }
        }
        let after = place.as_ref().map(|place| place.name.clone());
        let mut is_at_end = false;
        loop {
            let page = match answer {
                Ok(page) => page,
                Err(why) => {
                    self.is_complete = false;
                    warn(why);
                    break;
                }
            };
            self.names_left = self.names_left.saturating_sub(page.objects.len());
            let last = last_name(&page);
            let token = page.next_token.clone();
            self.take_in(page);
            let Some(token) = token else {
                is_at_end = true;
                break;
            };
            let name = last.or_else(|| place.take().map(|place| place.name));
            let name = name.unwrap_or_default();
            let place = place.insert(NamePlace { name, token });
            if self.names_left == 0 || self.requests_left == 0 {
                break;
            }
            answer = self.ask(None, Some(&place.token)).await;
        }
        let to = (!is_at_end).then(|| {
            let last = place.as_ref().map(|place| place.name.clone());
            last.unwrap_or_default()
        });
        if self.is_complete && !is_at_end {
            warn(format!(
                "Listed {} objects of {}; those after them are left to the next scans.",
                self.listed + self.archived - known,
                self.reader.description()
            ));
        }
        let is_whole = is_at_end && after.is_none();
        self.runs.push(NameRun {
            folder: None,
            after,
            to,
        });
        (is_whole, place.filter(|_| !is_at_end))
    }
}

/// Lists at most `max_listed` names of a bucket or container, going on where the `last` scan
/// stopped, and groups them by their patterns.
pub(super) async fn list_and_group_objects(
    reader: &dyn ObjectStoreReader,
    (container, prefix): (usize, &str),
    last: Option<&ListTurns>,
    exclusions: &[String],
    deadline: DateTime<Utc>,
    max_listed: usize,
    warn: &mut (dyn FnMut(String) + Send),
) -> ListedObjectGroups {
    let ListTurns {
        after, mut folders, ..
    } = last.cloned().unwrap_or_default();
    let mut list = NameList {
        reader,
        container,
        prefix,
        exclusions,
        deadline,
        names_left: max_listed,
        requests_left: max_listed.div_ceil(LIST_PAGE_SIZE) + SPARE_REQUESTS,
        listed: 0,
        archived: 0,
        groups: BTreeMap::new(),
        listed_keys: HashSet::new(),
        runs: Vec::new(),
        is_complete: true,
    };
    let pages = max_listed / LIST_PAGE_SIZE;
    // One that begins with the first name may list all of them.
    if after.is_some() && pages > 1 {
        let requests = (pages / FOLDER_SHARE).max(1);
        folders = list.look_into_folders(folders, requests, warn).await;
    }
    let (is_whole, after) = list.go_on_by_name(after, warn).await;

    let mut ordered: Vec<PatternGroup> = Vec::new();
    for mut group in list.groups.into_values() {
        group.objects.sort_by(by_recency);
        for format in &group.unread_formats {
            warn(format!(
                "{}: not scanned: {format} is not supported yet",
                group.pattern
            ));
        }
        if !group.objects.is_empty() {
            ordered.push(group);
        }
    }
    ListedObjectGroups {
        ordered,
        listed_keys: list.listed_keys,
        runs: list.runs,
        is_whole,
        is_complete: list.is_complete,
        after,
        folders,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_gone_where_every_name_was_listed_without_it() {
        let run = |folder: Option<&str>, after: Option<&str>, to: Option<&str>| NameRun {
            folder: folder.map(str::to_string),
            after: after.map(str::to_string),
            to: to.map(str::to_string),
        };
        let listed = |runs| ListedObjectGroups {
            listed_keys: HashSet::from(["b/2.csv".to_string()]),
            runs,
            ..ListedObjectGroups::default()
        };
        for (runs, gone) in [
            (vec![], ""),
            (
                vec![run(None, None, None)],
                "a.csv b/1.csv b/c/1.csv d/1.csv",
            ),
            // It ended there, or began.
            (vec![run(None, None, Some("b/2.csv"))], "a.csv b/1.csv"),
            (vec![run(None, Some("b/1.csv"), None)], "b/c/1.csv d/1.csv"),
            // The place that a cloud refused.
            (vec![run(None, Some("b"), Some("b"))], ""),
            // Of one folder it knows what stands in it, and not what stands in those within.
            (vec![run(Some("b/"), None, None)], "b/1.csv"),
            (vec![run(Some(""), None, None)], "a.csv"),
            (vec![run(Some("b/"), None, Some("b/0.csv"))], ""),
            (
                vec![run(Some("b/"), None, None), run(None, Some("c"), None)],
                "b/1.csv d/1.csv",
            ),
        ] {
            let listed = listed(runs);
            let is_gone = listed.is_gone();
            let files = ["a.csv", "b/1.csv", "b/2.csv", "b/c/1.csv", "d/1.csv"];
            let of_these: Vec<&str> = files.into_iter().filter(|file| is_gone(file)).collect();
            assert_eq!(of_these.join(" "), gone);
        }
    }
}

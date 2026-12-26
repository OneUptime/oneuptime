//! Every kind of entry a record's Feed can hold is one the server writes, or one named here with
//! why nothing does (#18004): nobody is told of a change whose kind has no writer, and nobody
//! would notice.

use crate::not_ported::rust_files;
use crate::support::TestResult;
use ou_model_hooks::resource_feeds::RESOURCE_FEEDS;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The kinds of entries nothing writes: the Feed's table, the kind, and why.
const WRITTEN_BY_NOTHING: &[(&str, &str, &str)] = &[
    ("AlertEpisodeFeed", "RootCause", TOLD_AS_AN_EDIT),
    ("AlertFeed", "EpisodeNotOpened", GROUPING_IS_TRIED_AGAIN),
    ("AlertFeed", "OnCallNotification", TOLD_AS_THE_POLICY_S),
    ("AlertFeed", "RemediationNotes", TOLD_AS_AN_EDIT),
    (
        "DataAssetFeed",
        "DescriptionUpdated",
        "a new description is told nowhere but in the audit log",
    ),
    (
        "DataSecurityIssueFeed",
        "AiExplanation",
        "what OneUptime AI found is told as AiAnalysis",
    ),
    (
        "DataSecurityIssueFeed",
        "EvidenceChanged",
        "each check renews the evidence, and tells of a new severity",
    ),
    ("IncidentEpisodeFeed", "RemediationNotes", TOLD_AS_AN_EDIT),
    ("IncidentEpisodeFeed", "RootCause", TOLD_AS_AN_EDIT),
    ("IncidentFeed", "EpisodeNotOpened", GROUPING_IS_TRIED_AGAIN),
    ("IncidentFeed", "OnCallNotification", TOLD_AS_THE_POLICY_S),
    ("IncidentFeed", "RemediationNotes", TOLD_AS_AN_EDIT),
    (
        "ScheduledMaintenanceFeed",
        "OnCallNotification",
        TOLD_AS_THE_POLICY_S,
    ),
    ("ScheduledMaintenanceFeed", "RemediationNotes", HAS_NONE),
    ("ScheduledMaintenanceFeed", "RootCause", HAS_NONE),
    (
        "SecurityCaseFeed",
        "AiTriage",
        "OneUptime AI does not triage a new case yet (#17949)",
    ),
    (
        "SecurityCaseFeed",
        "CaseUpdated",
        "its status, priority and assignee have a kind each",
    ),
];

const TOLD_AS_AN_EDIT: &str = "the entry of the edit says what it is now";
const TOLD_AS_THE_POLICY_S: &str = "who an on-call policy pages is told as OnCallPolicy";
const GROUPING_IS_TRIED_AGAIN: &str =
    "a grouping that fails is tried again; the log alone tells of one given up";
const HAS_NONE: &str = "a scheduled maintenance event has none";

/// The files of `ou-model-hooks` that declare the kinds of four Feeds as constants
/// (`IncidentFeedEventType::ROOT_CAUSE`), with the Feed's table.
const DECLARED_IN: [(&str, &str); 4] = [
    ("AlertEpisodeFeed", "alert_episode_feed.rs"),
    ("AlertFeed", "alert_feed.rs"),
    ("IncidentEpisodeFeed", "incident_episode_feed.rs"),
    ("IncidentFeed", "incident_feed.rs"),
];

/// The file that sorts the kinds for the chats entries are posted in. It writes none.
const SORTED_IN: &str = "feed_posts.rs";

/// The kinds of the entries of each Feed, by its table, as its model lists them
/// (`<table>EventType`).
fn kinds_of_entries() -> TestResult<BTreeMap<String, Vec<String>>> {
    let models = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/Common/Models/DatabaseModels");
    let mut kinds = BTreeMap::new();
    for entry in std::fs::read_dir(models)? {
        let path = entry?.path();
        let Some(feed) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !feed.ends_with("Feed") {
            continue;
        }
        let model = std::fs::read_to_string(&path)?;
        let Some((_, listed)) = model.split_once(&format!("export enum {feed}EventType {{")) else {
            continue;
        };
        let listed = listed.split("\n}").next().unwrap_or_default();
        let kind = |line: &str| Some(line.split_once(" = \"")?.1.strip_suffix("\",")?.to_string());
        kinds.insert(feed.to_string(), listed.lines().filter_map(kind).collect());
    }
    Ok(kinds)
}

/// The code of `source` that runs in a server: what stands before its own tests.
fn without_its_tests(source: &str) -> &str {
    let mut tests = source.match_indices("\n#[cfg(test)]\nmod ");
    let is_inline = |at: usize| {
        let declared = source[at..].lines().nth(2);
        declared.is_some_and(|line| line.ends_with('{'))
    };
    let tests = tests.find(|(at, _)| is_inline(*at));
    tests.map_or(source, |(at, _)| &source[..at])
}

/// What the server's code names of the kinds.
#[derive(Default)]
struct Named {
    /// The kinds it names in a string.
    in_strings: BTreeSet<String>,
    /// The Feeds' kinds it names in SQL, in a file that names the Feed's table.
    in_sql: BTreeSet<(String, String)>,
    /// The constants it uses: the Feed's table and the constant's name.
    constants: BTreeSet<(String, String)>,
}

impl Named {
    /// Reads the sources of the crates beside this one, without their tests and the files that
    /// name the kinds but write no entry.
    fn in_the_server(kinds: &BTreeMap<String, Vec<String>>) -> TestResult<Self> {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let hooks = crates.join("ou-model-hooks").join("src");
        let no_writers: Vec<PathBuf> = (DECLARED_IN.iter().map(|(_, file)| *file))
            .chain([SORTED_IN])
            .map(|file| hooks.join(file))
            .collect();
        let known: BTreeSet<&str> = kinds.values().flatten().map(String::as_str).collect();
        let mut named = Self::default();
        for entry in std::fs::read_dir(&crates)? {
            let source = entry?.path().join("src");
            let mut files = Vec::new();
            if source.is_dir() {
                rust_files(&source, &mut files)?;
            }
            for file in files {
                let is_test = |part: &str| {
                    part == "tests" || part == "tests.rs" || part.ends_with("_tests.rs")
                };
                let within = file.strip_prefix(&source)?;
                let mut parts = within.iter().filter_map(|part| part.to_str());
                if parts.any(is_test) || no_writers.contains(&file) {
                    continue;
                }
                named.read(
                    without_its_tests(&std::fs::read_to_string(&file)?),
                    kinds,
                    &known,
                );
            }
        }
        Ok(named)
    }

    /// Reads one file. What stands between two quotes is all that is looked at, so that it is
    /// read once for every kind.
    fn read(
        &mut self,
        source: &str,
        kinds: &BTreeMap<String, Vec<String>>,
        known: &BTreeSet<&str>,
    ) {
        let mut feeds = BTreeSet::new();
        for quoted in source.split('"') {
            if known.contains(quoted) {
                self.in_strings.insert(quoted.to_string());
            } else if kinds.contains_key(quoted) {
                feeds.insert(quoted);
            }
        }
        if !feeds.is_empty() {
            for quoted in source.split('\'').filter(|quoted| known.contains(quoted)) {
                for feed in &feeds {
                    let kind = (feed.to_string(), quoted.to_string());
                    self.in_sql.insert(kind);
                }
            }
        }
        // `IncidentFeedEventType::ROOT_CAUSE`
        let ends_a_name = |letter: char| !letter.is_ascii_alphanumeric() && letter != '_';
        for (at, path) in source.match_indices("EventType::") {
            let feed = source[..at].rsplit(ends_a_name).next();
            let constant = source[at + path.len()..].split(ends_a_name).next();
            if let (Some(feed), Some(constant)) = (feed, constant) {
                let constant = (feed.to_string(), constant.to_string());
                self.constants.insert(constant);
            }
        }
    }
}

/// The constant of each kind of the Feeds that declare them: its Feed's table and the kind, to
/// the constant's name.
fn constants_of_kinds() -> TestResult<BTreeMap<(String, String), String>> {
    let hooks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ou-model-hooks/src");
    let mut constants = BTreeMap::new();
    for (feed, file) in DECLARED_IN {
        let source = std::fs::read_to_string(hooks.join(file))?;
        for line in source.lines() {
            // `pub const ROOT_CAUSE: Self = Self("RootCause");`
            let Some((name, value)) = line
                .trim()
                .strip_prefix("pub const ")
                .and_then(|declared| declared.split_once(": Self = Self(\""))
            else {
                continue;
            };
            let kind = value.split('"').next().unwrap_or_default();
            constants.insert((feed.to_string(), kind.to_string()), name.to_string());
        }
    }
    Ok(constants)
}

#[test]
fn every_kind_of_feed_entry_is_written_or_says_why_not() -> TestResult {
    let kinds = kinds_of_entries()?;
    assert!(kinds.len() >= 27, "{} Feeds", kinds.len());
    let named = Named::in_the_server(&kinds)?;
    let constants = constants_of_kinds()?;
    assert!(constants.len() >= 100, "{} constants", constants.len());
    // `resource_feeds` puts these together of a resource's table and what became of it.
    let of_resources: BTreeSet<String> = (RESOURCE_FEEDS.iter())
        .flat_map(|words| {
            ["Created", "Updated", "Archived", "Restored"]
                .map(|event| format!("{}{event}", words.table))
        })
        .collect();
    let is_written = |feed: &str, kind: &str| {
        let kind_of_feed = (feed.to_string(), kind.to_string());
        let constant = constants.get(&kind_of_feed);
        constant.is_some_and(|name| {
            let used = (feed.to_string(), name.clone());
            named.constants.contains(&used)
        }) || named.in_strings.contains(kind)
            || named.in_sql.contains(&kind_of_feed)
            || of_resources.contains(kind)
    };

    let mut unlisted = Vec::new();
    for (feed, kinds) in &kinds {
        for kind in kinds {
            let is_listed = WRITTEN_BY_NOTHING
                .iter()
                .any(|(listed, listed_kind, _)| listed == feed && listed_kind == kind);
            if !is_listed && !is_written(feed, kind) {
                unlisted.push(format!("{feed}: {kind}"));
            }
        }
    }
    assert!(
        unlisted.is_empty(),
        "nothing writes these entries: write them, or say in WRITTEN_BY_NOTHING why not: {unlisted:#?}"
    );
    let stale: Vec<_> = WRITTEN_BY_NOTHING
        .iter()
        .filter(|(feed, kind, _)| {
            let mut listed = kinds.get(*feed).into_iter().flatten();
            !listed.any(|listed| listed == kind) || is_written(feed, kind)
        })
        .collect();
    assert!(
        stale.is_empty(),
        "WRITTEN_BY_NOTHING names entries that are written now, or that are gone: take them off: {stale:#?}"
    );
    Ok(())
}

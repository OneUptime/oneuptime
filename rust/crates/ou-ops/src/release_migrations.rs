//! The schema migrations a release's server runs as it starts, read from the
//! release's own files, and how many of them a database lacks (#18706):
//! `Scripts/Install/ReleaseMigrations.js`.
//!
//! The server runs two lists, one after the other: the migrations of the
//! releases before 18.8, whose server ran on Node.js, a list that is
//! finished (`typeorm_migrations.tsv`, which a database has in
//! `migrations`); and its own, which grows with each release (the files in
//! `ou-db-pg/migrations`, which a database has by name in
//! `ou_schema_migrations`). A list that is not there, or empty, says
//! nothing: the count is then unknown, which is never taken for none.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::Hash;
use std::path::Path;

use crate::runner::{Command, Runner};

/// Where a release lists the migrations of the releases before 18.8.
const NODE_MIGRATIONS_FILES: [&str; 3] = [
    "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv",
    "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
    "Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
];

/// Where it has its server's own, a file each: `<13-digit-timestamp>-<Name>.sql`.
pub(crate) const OWN_MIGRATIONS_FOLDER: &str = "rust/crates/ou-db-pg/migrations";

/// A schema migration: its timestamp and its name.
pub(crate) type Migration = (i64, String);

/// The schema migrations a release's server runs as it starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseMigrations {
    /// Those of the releases before 18.8, by their timestamps.
    pub node: Vec<i64>,
    /// The server's own, by their names.
    pub own: Vec<String>,
}

/// The 13-digit timestamp `text` is.
pub(crate) fn timestamp_of(text: &str) -> Option<i64> {
    (text.len() == 13 && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// TypeScript without its comments.
fn without_comments(source: &str) -> String {
    let mut text = String::with_capacity(source.len());
    let mut rest = source;
    while let Some((before, after)) = rest.split_once("/*") {
        let Some((_, after)) = after.split_once("*/") else {
            break;
        };
        text.push_str(before);
        text.push(' ');
        rest = after;
    }
    text.push_str(rest);
    text.lines()
        .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The migrations a list of the releases before 18.8 names, with their
/// timestamps: the lines of `typeorm_migrations.tsv`, or the classes of a
/// `SchemaMigrations/Index.ts`, whose names end with theirs. `None` when it
/// names none either way.
pub fn node_migrations_of(source: &str) -> Option<Vec<Migration>> {
    let code = without_comments(source);
    let found: Vec<Migration> = if let Some((_, list)) = code.split_once("export default [") {
        list.split(']')
            .next()
            .unwrap_or_default()
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
            .filter_map(|class| {
                let from = class.len().checked_sub(13)?;
                Some((timestamp_of(&class[from..])?, class.to_string()))
            })
            .collect()
    } else {
        source
            .lines()
            .filter_map(|line| {
                let (timestamp, name) = line.trim().split_once('\t')?;
                let name = name.split_whitespace().next()?;
                Some((timestamp_of(timestamp)?, name.to_string()))
            })
            .collect()
    };
    (!found.is_empty()).then_some(found)
}

/// The server's own migrations among the files of its folder. The folder
/// also has the last ones of the releases before 18.8 as SQL, which `node`,
/// the finished list, names already. `None` when it has no migration.
fn own_migrations_of(files: &[String], node: &[Migration]) -> Option<Vec<Migration>> {
    let listed: HashSet<&str> = node.iter().map(|(_, name)| name.as_str()).collect();
    let mut found: Vec<(i64, &str)> = files
        .iter()
        .filter_map(|file| {
            let name = file.trim().rsplit('/').next()?;
            let (timestamp, name) = name.strip_suffix(".sql")?.split_once('-')?;
            Some((timestamp_of(timestamp)?, name))
        })
        .collect();
    if found.is_empty() {
        return None;
    }
    found.sort_by_key(|(timestamp, _)| *timestamp);
    found.retain(|(timestamp, name)| !listed.contains(format!("{name}{timestamp}").as_str()));
    Some(
        found
            .into_iter()
            .map(|(timestamp, name)| (timestamp, name.to_string()))
            .collect(),
    )
}

/// What git says of the release at a commit.
pub(crate) fn git_shows(runner: &dyn Runner, folder: &Path, args: &[&str]) -> Option<String> {
    let shown = runner.run(&Command::new("git", args.iter().copied()).cwd(folder.to_path_buf()));
    shown.succeeded().then_some(shown.stdout)
}

/// The two lists of the release at `git_ref`, or of the one whose files are
/// in `folder`: the one of the releases before 18.8, and the server's own.
/// `None` when either cannot be read.
pub(crate) fn migrations_of(
    runner: &dyn Runner,
    folder: &Path,
    git_ref: Option<&str>,
) -> Option<(Vec<Migration>, Vec<Migration>)> {
    let (file, source) = NODE_MIGRATIONS_FILES.iter().find_map(|file| {
        let source = match git_ref {
            Some(at) => git_shows(runner, folder, &["show", &format!("{at}:{file}")]),
            None => fs::read_to_string(folder.join(file)).ok(),
        };
        source.map(|source| (*file, source))
    })?;
    let node = node_migrations_of(&source)?;
    // A release from before 18.8 has none of its own beside its list.
    if file.ends_with(".ts") {
        return Some((node, Vec::new()));
    }
    let files: Vec<String> = match git_ref {
        Some(at) => git_shows(
            runner,
            folder,
            &[
                "ls-tree",
                "--name-only",
                at,
                "--",
                &format!("{OWN_MIGRATIONS_FOLDER}/"),
            ],
        )?
        .lines()
        .map(str::to_string)
        .collect(),
        None => fs::read_dir(folder.join(OWN_MIGRATIONS_FOLDER))
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect(),
    };
    let own = own_migrations_of(&files, &node)?;
    Some((node, own))
}

/// What the server of the release at `git_ref` runs, or of the one whose
/// files are in `folder`. `None` when either list cannot be read.
pub fn release_migrations_of(
    runner: &dyn Runner,
    folder: &Path,
    git_ref: Option<&str>,
) -> Option<ReleaseMigrations> {
    let (node, own) = migrations_of(runner, folder, git_ref)?;
    Some(ReleaseMigrations {
        node: node.into_iter().map(|(timestamp, _)| timestamp).collect(),
        own: own.into_iter().map(|(_, name)| name).collect(),
    })
}

/// How many of `listed` are not in `ran`, where one entry of `ran` answers
/// for one of `listed`.
fn lacking<T: Eq + Hash>(listed: &[T], ran: &[T]) -> usize {
    let mut left: HashMap<&T, usize> = HashMap::new();
    for entry in ran {
        *left.entry(entry).or_default() += 1;
    }
    listed
        .iter()
        .filter(|entry| match left.get_mut(entry) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        })
        .count()
}

/// How many of a release's migrations a database has not run: `applied`
/// holds the timestamps of its `migrations`, `None` without that table,
/// `own_applied` the names of its `ou_schema_migrations`. `None` when either
/// side is unknown.
pub fn pending_migration_count(
    release: Option<&ReleaseMigrations>,
    applied: Option<&[i64]>,
    own_applied: &[String],
) -> Option<usize> {
    let release = release?;
    Some(lacking(&release.node, applied?) + lacking(&release.own, own_applied))
}

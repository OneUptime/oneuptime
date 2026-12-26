//! The guides send an administrator to the server's log with a search, such as `... logs app |
//! grep "TLS failed"`. This holds each of their searches to the line that it is meant to find:
//! whoever changes the words of one or the other learns here of the page or the code that still
//! has the old ones.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

/// The folders of the guides. Only the English pages: a translation has the same commands.
const GUIDES: [&str; 2] = [
    "packages/App/FeatureSet/Docs/Content/en",
    "HelmChart/Public/oneuptime/docs",
];

/// A search of the guides and the line it finds.
struct Known {
    /// What the page has `grep` look for.
    search: &'static str,
    /// The file under `rust/crates` that writes the line.
    file: &'static str,
    /// The line, or a part of it, as the code writes it.
    written: &'static str,
    /// What the log has in place of its `{}`.
    filled: &'static str,
}

const fn known(
    search: &'static str,
    file: &'static str,
    written: &'static str,
    filled: &'static str,
) -> Known {
    Known {
        search,
        file,
        written,
        filled,
    }
}

const KNOWN: &[Known] = &[
    known(
        "AdminHealth",
        "ou-admin/src/health_catalogue.rs",
        "AdminHealth: {}. {}",
        "",
    ),
    known(
        "ClickHouse schema sync",
        "ou-db-ch/src/schema/issues.rs",
        "ClickHouse schema sync: this could not be done",
        "",
    ),
    known(
        "CoreSSL",
        "ou-domain-core/src/custom_domain_certificates/primary_host.rs",
        "{JOB}: failed to provision SSL for ",
        "CoreSSL:EnsurePrimaryHostCertificate",
    ),
    known(
        "Create the admin account at",
        "ou-setup/src/first_admin.rs",
        "Create the admin account at {}",
        "",
    ),
    known(
        "ENCRYPTION_SECRET_FILE",
        "ou-config/src/lib.rs",
        "the file {setting}_FILE names.",
        "ENCRYPTION_SECRET",
    ),
    known(
        "Project auth not found for tenant ID",
        "ou-notifications/src/router/teams_handlers/commands.rs",
        "Project auth not found for tenant ID: ",
        "",
    ),
    known(
        "Startup Migration Failed",
        "ou-setup/src/startup.rs",
        "Startup Migration Failed: {name}",
        "",
    ),
    known(
        "TLS failed",
        "ou-tls/src/error.rs",
        "TLS failed: {words}",
        "",
    ),
    known(
        "Waiting for",
        "ou-admin/src/datastore_failure.rs",
        "Waiting for {} at {target}",
        "",
    ),
    known(
        "could not be started",
        "ou-domain-incidents/src/record_on_call/mod.rs",
        "On-call policy {pid} could not be started",
        "",
    ),
    known(
        "email event",
        "ou-notifications/src/router/email_event_refusals.rs",
        "Refused a post of {}'s email events (HTTP {})",
        "",
    ),
    known(
        "email event",
        "ou-notifications/src/router/email_handlers.rs",
        "Could not write {count} email event(s) of {}",
        "",
    ),
    known(
        "internet",
        "ou-probe/src/monitors/probe_egress.rs",
        "This probe lost its internet access",
        "",
    ),
    known(
        "license",
        "ou-app/src/licensing/watch.rs",
        "The OneUptime Enterprise license has lapsed (status: {})",
        "",
    ),
    known(
        "panicked at",
        "ou-runtime/src/faults.rs",
        "thread '{name}' panicked at {place}",
        "",
    ),
    known(
        "replica",
        "ou-db-pg/src/read_replica.rs",
        "PostgreSQL's read replica (DATABASE_READ_REPLICA_HOST) could not serve a read",
        "",
    ),
    known(
        "wal drain",
        "ou-telemetry/src/wal_writer.rs",
        "WAL drain to ClickHouse failed",
        "",
    ),
    known(
        "whatsapp|telegram",
        "ou-delivery-ledger/src/dispatch.rs",
        "A notification could not be sent. Its channel: {}.",
        "WhatsApp",
    ),
];

/// What the guides search for that is no line of the server's own.
const NO_LINE_OF_ITS_OWN: [&str; 2] = [
    // The reference that an answer shows, here one that is made up.
    "1a2b3c4d",
    // Whatever says that something failed, by its level or its words.
    "error|fatal|exception|panic|failed|unhandled",
];

/// A search in the server's log.
#[derive(Debug, PartialEq)]
struct Search {
    words: String,
    ignores_case: bool,
}

impl Search {
    /// The search of a page's `line`, where it has one.
    fn read(line: &str) -> Option<Self> {
        let (command, after) = line.split_once("grep ")?;
        let is_of_the_server = ["oneuptime-docker-agent", "oneuptime-podman-agent"]
            .iter()
            .all(|agent| !command.contains(agent));
        let reads_a_log = command.contains(" logs ") || after.contains("<your app logs>");
        if !reads_a_log || !is_of_the_server {
            return None;
        }
        let mut ignores_case = false;
        let mut rest = after.trim_start();
        while let Some(option) = rest.strip_prefix('-') {
            let (option, next) = option.split_once(' ')?;
            ignores_case |= option.contains('i');
            rest = next.trim_start();
            if option.ends_with('A') {
                // How many lines after it are shown too.
                rest = rest.split_once(' ')?.1.trim_start();
            }
        }
        let words = match rest.chars().next()? {
            quote @ ('"' | '\'') => rest[1..].split(quote).next()?,
            _ => rest.split_whitespace().next()?,
        };
        Some(Self {
            words: words.to_string(),
            ignores_case,
        })
    }

    fn finds(&self, line: &str) -> bool {
        self.words.split('|').any(|words| {
            if self.ignores_case {
                line.to_lowercase().contains(&words.to_lowercase())
            } else {
                line.contains(words)
            }
        })
    }
}

/// `written` with `filled` in place of each `{...}`.
fn as_the_log_has_it(written: &str, filled: &str) -> String {
    let mut line = String::new();
    let mut rest = written;
    while let Some((before, after)) = rest.split_once('{') {
        line.push_str(before);
        line.push_str(filled);
        rest = after.split_once('}').map_or("", |(_, after)| after);
    }
    line.push_str(rest);
    line
}

/// The production code of a file, without its comments.
fn code_of(source: &str) -> String {
    let production = source.split("\n#[cfg(test)]\nmod tests {").next();
    let lines = production.unwrap_or_default().lines();
    let code: Vec<&str> = lines
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    code.join("\n")
}

/// The pages under `folder`.
fn pages(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            pages(&path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "md") {
            found.push(path);
        }
    }
    Ok(())
}

#[test]
fn each_search_the_guides_give_finds_what_the_server_writes() -> Result<(), Box<dyn Error>> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut found = Vec::new();
    for folder in GUIDES {
        pages(&repository.join(folder), &mut found)?;
    }
    let mut wrong = Vec::new();
    let mut searched = BTreeSet::new();
    for page in found {
        let text = fs::read_to_string(&page)?;
        for (at, search) in text.lines().enumerate() {
            let Some(search) = Search::read(search) else {
                continue;
            };
            let place = format!("{}:{}", page.display(), at + 1);
            let mut lines = KNOWN
                .iter()
                .filter(|known| known.search == search.words)
                .peekable();
            if lines.peek().is_none() && !NO_LINE_OF_ITS_OWN.contains(&search.words.as_str()) {
                wrong.push(format!(
                    "{place} searches for {:?}: add the line that it finds to KNOWN",
                    search.words
                ));
            }
            for known in lines {
                let line = as_the_log_has_it(known.written, known.filled);
                if !search.finds(&line) {
                    wrong.push(format!("{place} does not find {line:?}"));
                }
            }
            searched.insert(search.words);
        }
    }
    for known in KNOWN {
        if !searched.contains(known.search) {
            wrong.push(format!("no guide searches for {:?}", known.search));
        }
        let source = fs::read_to_string(repository.join("rust/crates").join(known.file))?;
        if !code_of(&source).contains(known.written) {
            wrong.push(format!(
                "{} no longer writes {:?}, which the guides find with {:?}",
                known.file, known.written, known.search
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_search_is_read_from_its_command() {
    let read = |line: &str| Search::read(line).map(|search| (search.words, search.ignores_case));
    let search = |words: &str, ignores_case| Some((words.to_string(), ignores_case));
    assert_eq!(
        read("npm run logs -- app | grep -i replica"),
        search("replica", true)
    );
    assert_eq!(
        read("kubectl logs deploy/a --tail=9 | grep -A 5 \"Startup Migration Failed\""),
        search("Startup Migration Failed", false)
    );
    assert_eq!(
        read("npm run logs -- app | grep -i -E 'whatsapp|telegram'"),
        search("whatsapp|telegram", true)
    );
    assert_eq!(read("grep \"a b\" <your app logs>"), search("a b", false));
    assert_eq!(read("kubectl get pods | grep oneuptime"), None);
    assert_eq!(read("docker logs oneuptime-docker-agent | grep x"), None);
}

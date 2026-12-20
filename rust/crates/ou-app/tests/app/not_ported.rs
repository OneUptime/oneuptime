//! What this server does less of than Node did (`ou_app::not_ported`,
//! #14403): every refusal a route answers is in the register with its
//! routes and issue, every table whose Node service had hooks has hooks of
//! its own here or an entry that says what is not done, and the register
//! says nothing that is no longer so.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ou_app::database::{register_model_hooks, workflow_hook_deps};
use ou_app::not_ported::{NOT_PORTED_HOOKS, NOT_PORTED_ROUTES};
use ou_config::EnvSource;
use ou_db_pg::PgHookRegistry;
use ou_model_hooks::ModelHookDeps;
use ou_workers::catalog::core_job_catalog;
use ou_workers::not_ported::{is_not_run, Gap};

use crate::support::{unreachable_pool, TestResult};

/// How a route says that what it was asked is not served.
const REFUSAL: &str = "not served by this OneUptime server yet.";

/// The first issue of the Rust port's epic: a register entry names one at
/// least as recent.
const EPIC: u32 = 14_394;

/// The refusals in the source that no route answers, and why: each is the
/// answer of a provider the production composition replaces with a live one,
/// of a store without its PostgreSQL pool, which production always gives, or
/// a constant nothing reads.
const ANSWERED_BY_NO_ROUTE: &[(&str, &str)] = &[
    (
        "{singular_name} is not served by this OneUptime server yet.",
        "the answer for the tables not_served::NOT_SERVED names, and it names none",
    ),
    (
        "Adding a Meraki organization's devices is not served by this OneUptime server yet.",
        "a constant nothing reads: the route adds the devices",
    ),
    (
        "Checking a domain's TXT record is not served by this OneUptime server yet.",
        "production checks with LiveDomainVerifier",
    ),
    (
        "Checking an address is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Connecting GitHub is not served by this OneUptime server yet.",
        "a constant nothing reads: GitHub connects through its live routes",
    ),
    (
        "Connecting to a data source is not served by this OneUptime server yet.",
        "production connects with LiveDataSourceExecutor",
    ),
    (
        "Connecting {title} by signing in is not served by this OneUptime server yet.",
        "production signs in with LiveVideoCallOAuthProvider",
    ),
    (
        "Converting a query with AI is not served by this OneUptime server yet.",
        "production converts with LiveImportQueryConverter",
    ),
    (
        "Converting a query with OneUptime AI is not served by this OneUptime server yet.",
        "production converts with LiveImportQueryConverter",
    ),
    (
        "Data Observability is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Data Security is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool or OneUptime AI answers it",
    ),
    (
        "Data product badges are not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Finding the Zoom connections to reconnect is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Importing values into a watchlist is not served by this OneUptime server yet.",
        "only a server composed without its hooked database service or a PostgreSQL pool answers it",
    ),
    (
        "Issuing an AI agent key is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Listing GitHub installations is not served by this OneUptime server yet.",
        "nothing calls the refusing provider's method",
    ),
    (
        "Mattermost is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Production reviews of pull requests are not served by this OneUptime server yet.",
        "production composes Code's routes with ou_app::production_reviews",
    ),
    (
        "Querying a data source is not served by this OneUptime server yet.",
        "production queries with LiveDataSourceExecutor",
    ),
    (
        "Querying a project's metrics is not served by this OneUptime server yet.",
        "production queries with LiveDataSourceExecutor",
    ),
    (
        "Reading a cloud connection now is not served by this OneUptime server yet.",
        "production reads with LiveCloudConnectionClient",
    ),
    (
        "Reading a network controller connection now is not served by this OneUptime server yet.",
        "production reads with LiveControllerProber",
    ),
    (
        "Reading a list from its address is not served by this OneUptime server yet.",
        "only a server composed without security connections, its hooked database service or a PostgreSQL pool answers it",
    ),
    (
        "Reading automatic response policies is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Reading how far an erasure has got is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Reading an incident's security cases is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Reading what OneUptime protects is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Reading where the blocklist is enforced is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Reading which rules read a watchlist is not served by this OneUptime server yet.",
        "only a server composed without its hooked database service or a PostgreSQL pool answers it",
    ),
    (
        "Refreshing a monitor's current status is not served by this OneUptime server yet.",
        "production refreshes with StoreMonitorRefresher",
    ),
    (
        "Starting a discovery import is not served by this OneUptime server yet.",
        "a constant nothing reads: the routes start imports",
    ),
    (
        "Testing a cloud connection is not served by this OneUptime server yet.",
        "production tests with LiveCloudConnectionClient",
    ),
    (
        "Testing a network controller connection is not served by this OneUptime server yet.",
        "production tests with LiveControllerProber",
    ),
    (
        "Testing a resource's AI access is not served by this OneUptime server yet.",
        "production tests with LiveCloudConnectionClient",
    ),
    (
        "Testing a video call connection is not served by this OneUptime server yet.",
        "only a store without a PostgreSQL pool answers it",
    ),
    (
        "Zoom's events are not served by this OneUptime server yet.",
        "production takes them with LiveVideoCallOAuthProvider",
    ),
];

/// The refusals only the enterprise module (`ee/Rust/ou-ee`) answers, whose
/// source this test, of the Community Edition, does not read: the module's own
/// tests check it answers each as the register says. None today.
const ANSWERED_IN_THE_ENTERPRISE_MODULE: &[&str] = &[];

/// The tables whose Node hooks the enterprise module ports
/// (`ee/Rust/ou-ee`), which this test, of the Community Edition, does not
/// build.
const PORTED_IN_THE_ENTERPRISE_MODULE: &[&str] = &[
    "BillingInvoice",
    "BillingPaymentMethod",
    "EnterpriseLicense",
    "ProjectSCIM",
    "StatusPageSCIM",
];

/// The tables whose Node hooks' work this server does outside a hook of the
/// table's own, and where.
const PORTED_OUTSIDE_THE_HOOKS: &[(&str, &str)] = &[
    (
        "AlertEpisodeFeed",
        "ou-db-pg record_privacy: feed entries of private alert episodes are hidden",
    ),
    (
        "AlertFeed",
        "ou-db-pg record_privacy: feed entries of private alerts are hidden",
    ),
    (
        "AlertMeasurementValue",
        "ou-db-pg record_privacy: measurements of private alerts are hidden",
    ),
    (
        "AuditLog",
        "ou-analytics-api base_api: the resource-type filter finds both names of on-call schedules",
    ),
    (
        "AutoRemediationDecision",
        "ou-db-pg record_privacy: decisions about private incidents and alerts are hidden",
    ),
    (
        "AutoRemediationSuggestion",
        "ou-db-pg record_privacy: suggestions about private incidents and alerts are hidden",
    ),
    (
        "DatabaseServerFeed",
        "ou-db-pg service: create permission and the database's project are checked for every table",
    ),
    (
        "ExceptionInstance",
        "ou-analytics-api base_api: lists and counts show original occurrences only",
    ),
    (
        "IncidentEpisodeFeed",
        "ou-db-pg record_privacy: feed entries of private episodes are hidden",
    ),
    (
        "IncidentFeed",
        "ou-db-pg record_privacy: feed entries of private incidents are hidden",
    ),
    (
        "IncidentMeasurementValue",
        "ou-db-pg record_privacy: measurements of private incidents are hidden",
    ),
    (
        "KubernetesCostAllocation",
        "ou-analytics-api created_rows: a created cost row's efficiency weight and weighted efficiency are worked out from its costs",
    ),
    (
        "KubernetesAiAgent",
        "ou-runbook server_api: an agent's key is checked against PostgreSQL on every request, and an agent deleted there is forgotten, so an edit or a delete applies at once on every process",
    ),
    (
        "Log",
        "ou-analytics-api base_api: picked resources become the entity keys logs carry",
    ),
    (
        "Metric",
        "ou-analytics-api base_api: a list of metrics that looks for exemplars is kept to the host's or cluster's own rows",
    ),
    (
        "ProfileSample",
        "ou-analytics-api base_api and pprof: stored frames are filled in on read",
    ),
    (
        "ResourceAiAgent",
        "ou-runbook server_api: an agent's credentials are checked against PostgreSQL on every request, and an agent deleted there is forgotten, so an edit or a delete applies at once on every process",
    ),
    (
        "ScheduledMaintenanceCalendarFeed",
        "ou-domain-platform ical_shortlink_import_ops and pg_ops: one feed per project, its token made by the server",
    ),
    (
        "SecurityEvent",
        "ou-analytics-api created_rows: an event created through the API names an Azure resource by its ID in lower case, once",
    ),
    (
        "ShortLink",
        "ou-domain-incidents live_notifications: the only writer makes the random code",
    ),
    (
        "Span",
        "ou-analytics-api base_api and query_rewrites: resource filters become entity conditions",
    ),
    (
        "StatusPageFooterLink",
        "ou-db-pg service: a status page is required; deletes go by id",
    ),
    (
        "UserTwoFactorBackupCode",
        "ou-domain-core users: the only writer sets the user and hash and never marks codes used",
    ),
];

/// The tables whose Node service overrides a model hook
/// (`node_hooked_tables.txt`).
fn node_hooked_tables() -> Vec<&'static str> {
    include_str!("node_hooked_tables.txt")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}

/// The server's model hooks, as the Community Edition registers them.
fn server_hooks() -> TestResult<PgHookRegistry> {
    let pool = unreachable_pool()?;
    let mut registry = PgHookRegistry::new();
    register_model_hooks(
        &mut registry,
        &ModelHookDeps::new(),
        &workflow_hook_deps(&EnvSource::default(), &pool),
    )?;
    Ok(registry)
}

/// The `.rs` files under `dir`, into `files`.
fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) -> TestResult {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            rust_files(&path, files)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

/// The string literals in the sources of the crates beside this one that
/// say what a route was asked is not served, but those of the register.
fn refusals_in_the_source() -> TestResult<BTreeSet<String>> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let register = here.join("src").join("not_ported.rs").canonicalize()?;
    let mut files = Vec::new();
    for entry in std::fs::read_dir(here.join(".."))? {
        let source = entry?.path().join("src");
        if source.is_dir() {
            rust_files(&source, &mut files)?;
        }
    }
    let mut refusals = BTreeSet::new();
    for file in files {
        if file.canonicalize()? == register {
            continue;
        }
        let text = std::fs::read_to_string(&file)?;
        for (at, _) in text.match_indices(REFUSAL) {
            let start = text[..at].rfind('"').map_or(0, |quote| quote + 1);
            refusals.insert(text[start..at + REFUSAL.len()].to_string());
        }
    }
    Ok(refusals)
}

/// The core jobs the jobs' register says are not run: those the server
/// neither schedules nor takes.
pub fn not_run_core_jobs() -> BTreeSet<String> {
    core_job_catalog()
        .iter()
        .map(|spec| spec.name)
        .filter(|name| is_not_run(name))
        .map(str::to_string)
        .collect()
}

#[test]
fn every_refusal_in_the_source_is_in_the_register_or_answered_by_no_route() -> TestResult {
    let found = refusals_in_the_source()?;
    let registered: BTreeSet<&str> = NOT_PORTED_ROUTES.iter().map(|entry| entry.answer).collect();
    let unanswered: BTreeSet<&str> = ANSWERED_BY_NO_ROUTE
        .iter()
        .map(|(answer, _)| *answer)
        .collect();
    let unlisted: Vec<&String> = found
        .iter()
        .filter(|answer| {
            !registered.contains(answer.as_str()) && !unanswered.contains(answer.as_str())
        })
        .collect();
    assert!(
        unlisted.is_empty(),
        "refusals in the source that ou_app::not_ported::NOT_PORTED_ROUTES does not name: add each, with the routes that answer it and the issue that tracks them: {unlisted:#?}"
    );
    let gone: Vec<&&str> = registered
        .iter()
        .filter(|answer| {
            !found.contains(**answer) && !ANSWERED_IN_THE_ENTERPRISE_MODULE.contains(*answer)
        })
        .collect();
    let unregistered: Vec<&&str> = ANSWERED_IN_THE_ENTERPRISE_MODULE
        .iter()
        .filter(|answer| !registered.contains(**answer))
        .collect();
    assert!(
        unregistered.is_empty(),
        "ANSWERED_IN_THE_ENTERPRISE_MODULE names refusals NOT_PORTED_ROUTES does not: {unregistered:#?}"
    );
    assert!(
        gone.is_empty(),
        "NOT_PORTED_ROUTES names refusals no longer in the source: remove them: {gone:#?}"
    );
    let stale: Vec<&&str> = unanswered
        .iter()
        .filter(|answer| !found.contains(**answer))
        .collect();
    assert!(
        stale.is_empty(),
        "ANSWERED_BY_NO_ROUTE names refusals no longer in the source: remove them: {stale:#?}"
    );
    let both: Vec<&&str> = registered.intersection(&unanswered).collect();
    assert!(
        both.is_empty(),
        "refusals both in the register and answered by no route: {both:#?}"
    );
    Ok(())
}

#[test]
fn the_registers_are_in_order_and_name_their_issues() {
    let methods = ["GET", "POST", "PUT", "PATCH", "DELETE"];
    assert!(
        NOT_PORTED_ROUTES.is_empty(),
        "every route from Node is now ported (#14403)"
    );
    assert!(
        NOT_PORTED_HOOKS.is_empty(),
        "every model hook from Node is now ported (#14403)"
    );
    for pair in NOT_PORTED_ROUTES.windows(2) {
        if let [before, after] = pair {
            assert!(
                before.answer < after.answer,
                "the routes' register is sorted by answer, once each: {:?} then {:?}",
                before.answer,
                after.answer
            );
        }
    }
    for entry in NOT_PORTED_ROUTES {
        assert!(entry.answer.ends_with(REFUSAL), "{entry:?}");
        assert!(entry.issue >= EPIC, "{entry:?}");
        assert!(!entry.routes.is_empty(), "{entry:?}");
        assert!(
            entry.routes.windows(2).all(|pair| pair[0] < pair[1]),
            "{entry:?}: its routes are sorted, once each"
        );
        for route in entry.routes {
            // Under /api, or where an agent's ingest routes are served.
            let (verbs, path) = route.split_once(" /").unwrap_or(("", ""));
            assert!(
                !path.is_empty() && verbs.split(", ").all(|verb| methods.contains(&verb)),
                "{route:?}: a route is its methods, then its path as served"
            );
        }
    }
    for pair in NOT_PORTED_HOOKS.windows(2) {
        if let [before, after] = pair {
            assert!(
                before.table < after.table,
                "the hooks' register is sorted by table, once each: {} then {}",
                before.table,
                after.table
            );
        }
    }
    for entry in NOT_PORTED_HOOKS {
        assert!(entry.issue >= EPIC, "{entry:?}");
        assert!(!entry.when.is_empty(), "{entry:?}");
        assert!(
            entry.missing.ends_with('.') && entry.missing.len() > 20,
            "{entry:?}: say in a sentence what Node's hooks did that is not done"
        );
    }
}

#[tokio::test]
async fn every_table_with_node_hooks_has_its_own_here_or_says_why_not() -> TestResult {
    let registry = server_hooks()?;
    let own: BTreeSet<&str> = registry.tables_with_own_hooks().into_iter().collect();
    // A table whose entry says none of Node's hooks' work is done has no hook
    // of its own here; one whose entry says Partial may.
    for entry in NOT_PORTED_HOOKS
        .iter()
        .filter(|entry| entry.gap == Gap::NotRun)
    {
        assert!(
            !own.contains(entry.table),
            "the server registers hooks of its own for {}: make its entry Partial and say what is still missing, or remove it",
            entry.table
        );
    }
    let registered: BTreeSet<&str> = NOT_PORTED_HOOKS.iter().map(|entry| entry.table).collect();
    let elsewhere: BTreeSet<&str> = PORTED_OUTSIDE_THE_HOOKS
        .iter()
        .map(|(table, _)| *table)
        .chain(PORTED_IN_THE_ENTERPRISE_MODULE.iter().copied())
        .collect();
    let node = node_hooked_tables();
    assert!(node.len() > 400, "{} tables", node.len());
    let unaccounted: Vec<&str> = node
        .iter()
        .copied()
        .filter(|table| {
            !own.contains(table) && !registered.contains(table) && !elsewhere.contains(table)
        })
        .collect();
    assert!(
        unaccounted.is_empty(),
        "tables whose Node service had hooks, with none here and no entry in ou_app::not_ported::NOT_PORTED_HOOKS: port their hooks or add an entry saying what is not done: {unaccounted:#?}"
    );
    let redundant: Vec<&str> = elsewhere
        .iter()
        .copied()
        .filter(|table| own.contains(table) || registered.contains(table))
        .collect();
    assert!(
        redundant.is_empty(),
        "tables listed as ported elsewhere that have hooks here or a register entry: {redundant:#?}"
    );
    Ok(())
}

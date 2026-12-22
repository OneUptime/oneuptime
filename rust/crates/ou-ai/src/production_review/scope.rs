//! WHAT OF PRODUCTION A PULL REQUEST'S REVIEW MAY READ (Node's `ProductionReviewScope`).
//!
//! The same rule the code agent's production telemetry follows
//! ([`crate::code_fix::telemetry_scope`]): the review's project, and the services its
//! repository serves - those the repository resolution maps to it from their own facts, never
//! a company AI tool's private chats. Nothing else is read, whoever wrote the pull request and
//! whatever it changes.
//!
//! Among them, the services a change TOUCHES ([`touched_services`]): in a monorepo each
//! service's code lives under a folder of its own (found from where its stack traces run), and
//! a change under that folder is that service's; a change under no known folder belongs to the
//! services whose folder is not known.
//!
//! And the RUM applications the repository is the front end of (#11395), whose session replays
//! hold what a web or mobile app's code sends: a browser log's attributes, a browser span's, a
//! session's user. A RUM application is the repository's when its App Identifier - the
//! `service.name` its browser or mobile SDK sends - names a service the repository serves (the
//! service its builds' source maps are uploaded under), or names the repository itself, as a
//! fix of the application's leaks finds its repository; or when the repository is the
//! project's only one. A changed file is the application's front end unless OneUptime knows it
//! is not ([`front_end_applications`]): it is outside the application's folder, when that
//! folder is known, or written in a language no browser and no mobile app runs (Go, Python,
//! Ruby). What cannot be placed is never guessed away: a file is a back end's only when it
//! surely is.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use ou_db_pg::DbError;
use parking_lot::Mutex;
use sqlx::Row;
use uuid::Uuid;

use super::diff::{file_extension, ChangedCode, ChangedCodeFile};
use crate::code_fix::telemetry_scope::{
    RepositoryServices, ScopedService, TelemetryScope, MAX_SCOPED_SERVICE_NAME_LENGTH,
    SCOPE_CACHE_TTL,
};
use crate::code_task::readiness::{resolve_by_name_with_evidence, ResolvableRepository};
use crate::untrusted_line;

/// The most RUM applications of a project read for a repository (`MAX_SCOPE_RUM_APPLICATIONS`).
pub const MAX_SCOPE_RUM_APPLICATIONS: i64 = 200;

/// The languages no browser and no mobile app runs, by their files' extensions: a file in one
/// is a server's, whichever folder it is in (`SERVER_ONLY_EXTENSIONS`). JavaScript and
/// TypeScript, and every language a mobile app is written in (Swift, Kotlin, Java,
/// Objective-C, Dart, C#), may be either.
pub const SERVER_ONLY_EXTENSIONS: [&str; 14] = [
    "py", "rb", "php", "go", "ex", "exs", "erl", "hrl", "pl", "pm", "jl", "hs", "clj", "groovy",
];

/// The most repositories whose scope is kept at once (`MAX_CACHED_SCOPES`).
const MAX_CACHED_SCOPES: usize = 500;

/// The name an application with none is shown by.
const UNNAMED_APPLICATION: &str = "Unnamed application";

/// A RUM application whose front end the repository is (#11395,
/// `ProductionReviewRumApplication`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RumApplicationOfRepository {
    /// The application.
    pub id: Uuid,
    /// Its name as the review shows it: one line, redacted, held to a length.
    pub name: String,
    /// Where its code is in the repository, when the scope knows it: the folder of the service
    /// its builds' source maps are uploaded under, found from where that service's stack
    /// traces run.
    pub path_in_repository: Option<String>,
}

/// A RUM application as the repository is looked for by it: its row's facts
/// (`RumApplicationFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RumApplicationFacts {
    /// The application.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The `service.name` its SDK sends.
    pub app_identifier: String,
}

/// What the scope reads: a repository's services (`CodeAgentTelemetryScope
/// .findRepositoryServices`), the project's repositories AI can work in
/// (`CodeRepositoryService.getResolvableRepositories`) and its RUM applications.
#[async_trait]
pub trait ScopeReads: Send + Sync {
    /// The services `code_repository_id` serves, with no run's subject.
    async fn repository_services(
        &self,
        project_id: Uuid,
        code_repository_id: Uuid,
    ) -> Result<RepositoryServices, DbError>;

    /// The repositories of `project_id` AI can work in.
    async fn resolvable_repositories(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError>;

    /// The first [`MAX_SCOPE_RUM_APPLICATIONS`] RUM applications of `project_id`, by name, read
    /// as OneUptime itself.
    async fn rum_applications(&self, project_id: Uuid)
        -> Result<Vec<RumApplicationFacts>, DbError>;
}

#[async_trait]
impl ScopeReads for TelemetryScope {
    async fn repository_services(
        &self,
        project_id: Uuid,
        code_repository_id: Uuid,
    ) -> Result<RepositoryServices, DbError> {
        self.find_repository_services(project_id, code_repository_id, None)
            .await
    }

    async fn resolvable_repositories(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        TelemetryScope::resolvable_repositories(self, project_id).await
    }

    async fn rum_applications(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<RumApplicationFacts>, DbError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "appIdentifier" FROM "RumApplication"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "name" ASC
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(MAX_SCOPE_RUM_APPLICATIONS)
        .fetch_all(self.pool())
        .await
        .map_err(|error| {
            DbError::Database(format!("Reading the RUM applications failed: {error}"))
        })?;
        rows.iter()
            .map(|row| {
                let text = |column: &str| {
                    row.try_get::<Option<String>, _>(column)
                        .map(Option::unwrap_or_default)
                };
                Ok(RumApplicationFacts {
                    id: row.try_get("_id")?,
                    name: text("name")?,
                    app_identifier: text("appIdentifier")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(|error| {
                DbError::Database(format!("Reading the RUM applications failed: {error}"))
            })
    }
}

/// What was worked out per repository, kept for [`SCOPE_CACHE_TTL`]: at most
/// [`MAX_CACHED_SCOPES`] repositories, the oldest let go first.
struct Kept<T> {
    entries: Mutex<Vec<(String, Instant, T)>>,
}

impl<T: Clone> Kept<T> {
    fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }

    /// What is kept for `key`, while it is fresh.
    fn get(&self, key: &str) -> Option<T> {
        let now = Instant::now();
        self.entries
            .lock()
            .iter()
            .find(|(kept, expires_at, _)| kept == key && *expires_at > now)
            .map(|(_, _, value)| value.clone())
    }

    /// Keeps `value` for `key`: the expired go first, then the oldest, until it fits.
    fn keep(&self, key: String, value: T) {
        let now = Instant::now();
        let mut entries = self.entries.lock();
        entries.retain(|(kept, expires_at, _)| *expires_at > now && *kept != key);
        while entries.len() >= MAX_CACHED_SCOPES {
            entries.remove(0);
        }
        entries.push((key, now + SCOPE_CACHE_TTL, value));
    }
}

/// A repository's scope, and the RUM applications it is the front end of, worked out once
/// every [`SCOPE_CACHE_TTL`] (Node's `ProductionReviewScope`): working one out reads the
/// repositories' files and the project's recent exception groups, and every push to every pull
/// request of a busy repository asks.
pub struct ProductionReviewScope {
    reads: Arc<dyn ScopeReads>,
    scopes: Kept<RepositoryServices>,
    applications: Kept<Vec<RumApplicationOfRepository>>,
}

/// Nothing of the reads is printed.
impl std::fmt::Debug for ProductionReviewScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProductionReviewScope")
            .finish_non_exhaustive()
    }
}

/// The key a repository's scope is kept by.
fn key_of(project_id: Uuid, code_repository_id: Uuid) -> String {
    format!("{project_id}:{code_repository_id}")
}

impl ProductionReviewScope {
    /// A scope that reads with `reads`.
    pub fn new(reads: Arc<dyn ScopeReads>) -> Self {
        Self {
            reads,
            scopes: Kept::new(),
            applications: Kept::new(),
        }
    }

    /// The services `code_repository_id` serves (`get`), worked out once every
    /// [`SCOPE_CACHE_TTL`].
    pub async fn get(
        &self,
        project_id: Uuid,
        code_repository_id: Uuid,
    ) -> Result<RepositoryServices, DbError> {
        let key = key_of(project_id, code_repository_id);
        if let Some(scope) = self.scopes.get(&key) {
            return Ok(scope);
        }
        let scope = self
            .reads
            .repository_services(project_id, code_repository_id)
            .await?;
        self.scopes.keep(key, scope.clone());
        Ok(scope)
    }

    /// The RUM applications `code_repository_id` is the front end of (#11395,
    /// `getRumApplications`), of the services it serves (`services`, its scope's): worked out
    /// once every [`SCOPE_CACHE_TTL`], and asked only when a review has a point a web or mobile
    /// app's code could have written. Never fails: none when they cannot be read, tried again
    /// on the next review.
    pub async fn rum_applications(
        &self,
        project_id: Uuid,
        code_repository_id: Uuid,
        services: &[ScopedService],
    ) -> Vec<RumApplicationOfRepository> {
        let key = key_of(project_id, code_repository_id);
        if let Some(applications) = self.applications.get(&key) {
            return applications;
        }
        let applications = match self
            .read_rum_applications(project_id, code_repository_id, services)
            .await
        {
            Ok(applications) => applications,
            Err(error) => {
                tracing::debug!(
                    %code_repository_id,
                    "Production review: the RUM applications a repository is the front end of could not be read: {error}"
                );
                return Vec::new();
            }
        };
        self.applications.keep(key, applications.clone());
        applications
    }

    async fn read_rum_applications(
        &self,
        project_id: Uuid,
        code_repository_id: Uuid,
        services: &[ScopedService],
    ) -> Result<Vec<RumApplicationOfRepository>, DbError> {
        let applications = self.reads.rum_applications(project_id).await?;
        if applications.is_empty() {
            return Ok(Vec::new());
        }
        let repositories = self.reads.resolvable_repositories(project_id).await?;
        Ok(find_rum_applications_of_repository(
            code_repository_id,
            &repositories,
            &applications,
            services,
        ))
    }
}

/// Whether `path` is `folder` or under it, by whole segments.
fn is_under(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// A folder, when one is known.
fn known_folder(folder: Option<&str>) -> Option<&str> {
    folder.filter(|folder| !folder.is_empty())
}

/// How deep `folder` is.
fn depth_of(folder: &str) -> usize {
    folder.split('/').count()
}

/// Of `candidates`, those whose folder holds a path `holds` accepts - the deepest folder wins.
fn deepest_holders<'a, T>(
    candidates: impl Iterator<Item = (&'a T, &'a str)>,
    holds: impl Fn(&str) -> bool,
) -> Vec<&'a T> {
    let mut deepest = 0;
    let mut owners: Vec<&T> = Vec::new();
    for (candidate, folder) in candidates {
        if !holds(folder) {
            continue;
        }
        let depth = depth_of(folder);
        if depth > deepest {
            deepest = depth;
            owners = vec![candidate];
        } else if depth == deepest {
            owners.push(candidate);
        }
    }
    owners
}

/// The RUM applications of `applications` whose front end `code_repository_id` is
/// (`findRumApplicationsOfRepository`): by a service the repository serves that the App
/// Identifier names - its folder then the application's - else by the repository resolution,
/// asked the App Identifier as a service's name (an exact match of the repository's name, or
/// the project's only repository). No repository's files are read.
pub fn find_rum_applications_of_repository(
    code_repository_id: Uuid,
    repositories: &[ResolvableRepository],
    applications: &[RumApplicationFacts],
    services: &[ScopedService],
) -> Vec<RumApplicationOfRepository> {
    let mut found: Vec<RumApplicationOfRepository> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for application in applications {
        let code_name = application.app_identifier.trim();
        if seen.contains(&application.id) {
            continue;
        }
        let shown = [application.name.as_str(), code_name]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or(UNNAMED_APPLICATION);
        let name = untrusted_line(shown, MAX_SCOPED_SERVICE_NAME_LENGTH);
        let service = (!code_name.is_empty())
            .then(|| {
                let code_name = code_name.to_lowercase();
                services
                    .iter()
                    .find(|service| service.name.trim().to_lowercase() == code_name)
            })
            .flatten();
        if let Some(service) = service {
            seen.insert(application.id);
            found.push(RumApplicationOfRepository {
                id: application.id,
                name,
                path_in_repository: service.path_in_repository.clone(),
            });
            continue;
        }
        let asked = [code_name, application.name.as_str()]
            .into_iter()
            .find(|name| !name.is_empty());
        let is_this_repository = resolve_by_name_with_evidence(asked, repositories)
            .is_some_and(|resolved| resolved.id == code_repository_id);
        if is_this_repository {
            seen.insert(application.id);
            found.push(RumApplicationOfRepository {
                id: application.id,
                name,
                path_in_repository: None,
            });
        }
    }
    found
}

/// Whether a browser or a mobile app may run the file at `path`: not one of a server's
/// language alone (#11395, `mayBeFrontEnd`).
pub fn may_be_front_end(path: &str) -> bool {
    !SERVER_ONLY_EXTENSIONS.contains(&file_extension(path).as_str())
}

/// The RUM applications a changed file at `path` may be the front end of, of the repository's
/// (#11395, `getFrontEndApplications`): none for a file in a language no browser and no mobile
/// app runs; else those whose folder holds it (the deepest), or - under no known folder - each
/// one whose folder is not known, as a change under no known folder is each such service's. A
/// file OneUptime cannot place is never taken for a back end's.
pub fn front_end_applications<'a>(
    path: &str,
    applications: &'a [RumApplicationOfRepository],
) -> Vec<&'a RumApplicationOfRepository> {
    if !may_be_front_end(path) {
        return Vec::new();
    }
    let placed = applications.iter().filter_map(|application| {
        known_folder(application.path_in_repository.as_deref()).map(|folder| (application, folder))
    });
    let owners = deepest_holders(placed, |folder| is_under(path, folder));
    if !owners.is_empty() {
        return owners;
    }
    applications
        .iter()
        .filter(|application| known_folder(application.path_in_repository.as_deref()).is_none())
        .collect()
}

/// The services whose folder holds `file`, before or after a rename: the deepest folder wins
/// (`getOwners`).
fn owners_of<'a>(
    file: &ChangedCodeFile,
    pathed: &[(&'a ScopedService, &'a str)],
) -> Vec<&'a ScopedService> {
    let previous = file
        .previous_path
        .as_deref()
        .filter(|previous| !previous.is_empty());
    deepest_holders(
        pathed.iter().map(|(service, folder)| (*service, *folder)),
        |folder| {
            is_under(&file.path, folder)
                || previous.is_some_and(|previous| is_under(previous, folder))
        },
    )
}

/// The services the changed files are under (`getTouchedServices`): for each file, the
/// services whose folder holds it (the deepest), or - under no known folder - every service
/// whose folder is not known. The most touched first.
pub fn touched_services<'a>(
    services: &'a [ScopedService],
    changed: &ChangedCode,
) -> Vec<&'a ScopedService> {
    let pathed: Vec<(&ScopedService, &str)> = services
        .iter()
        .filter_map(|service| {
            known_folder(service.path_in_repository.as_deref()).map(|folder| (service, folder))
        })
        .collect();
    let unpathed: Vec<&ScopedService> = services
        .iter()
        .filter(|service| known_folder(service.path_in_repository.as_deref()).is_none())
        .collect();
    let mut counts: HashMap<Uuid, usize> = HashMap::new();
    for file in &changed.files {
        let owners = owners_of(file, &pathed);
        let touched = if owners.is_empty() {
            &unpathed
        } else {
            &owners
        };
        for service in touched {
            *counts.entry(service.id).or_default() += 1;
        }
    }
    let mut touched: Vec<&ScopedService> = services
        .iter()
        .filter(|service| counts.contains_key(&service.id))
        .collect();
    touched.sort_by_key(|service| Reverse(counts.get(&service.id).copied().unwrap_or_default()));
    touched
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::code_fix::telemetry_scope::RepositoryServicesGap;
    use crate::production_review::diff::{read_changed_code, PullRequestFileInput};

    fn service(id: u128, path: Option<&str>) -> ScopedService {
        ScopedService {
            id: Uuid::from_u128(id),
            name: format!("service-{id}"),
            method: if path.is_some() {
                "stack-trace"
            } else {
                "name-match"
            },
            evidence: String::new(),
            path_in_repository: path.map(ToString::to_string),
        }
    }

    fn billing() -> ScopedService {
        service(1, Some("services/billing"))
    }
    fn checkout() -> ScopedService {
        service(2, Some("services/checkout"))
    }
    fn checkout_api() -> ScopedService {
        service(3, Some("services/checkout/api"))
    }
    fn monolith() -> ScopedService {
        service(4, None)
    }

    fn changed_files(paths: &[&str]) -> ChangedCode {
        let files: Vec<PullRequestFileInput> = paths
            .iter()
            .map(|path| PullRequestFileInput {
                filename: path.to_string(),
                previous_filename: None,
                status: "modified".to_string(),
                patch: None,
            })
            .collect();
        read_changed_code(&files, false)
    }

    fn touched(services: &[ScopedService], changed: &ChangedCode) -> Vec<ScopedService> {
        touched_services(services, changed)
            .into_iter()
            .cloned()
            .collect()
    }

    #[test]
    fn a_change_under_a_services_folder_is_that_services() {
        assert_eq!(
            touched(
                &[billing(), checkout(), monolith()],
                &changed_files(&["services/billing/src/charge.ts"])
            ),
            [billing()]
        );
    }

    #[test]
    fn the_deepest_folder_holding_a_file_wins() {
        assert_eq!(
            touched(
                &[checkout(), checkout_api()],
                &changed_files(&["services/checkout/api/routes.ts"])
            ),
            [checkout_api()]
        );
    }

    #[test]
    fn a_change_under_no_known_folder_belongs_to_the_services_whose_folder_is_not_known() {
        assert_eq!(
            touched(
                &[billing(), monolith()],
                &changed_files(&["libs/shared/money.ts"])
            ),
            [monolith()]
        );
    }

    #[test]
    fn a_folder_is_a_whole_segment_billing_v2_is_not_billing() {
        assert_eq!(
            touched(
                &[billing()],
                &changed_files(&["services/billing-v2/src/a.ts"])
            ),
            []
        );
    }

    #[test]
    fn a_renamed_file_belongs_where_it_came_from_too() {
        let changed = read_changed_code(
            &[PullRequestFileInput {
                filename: "libs/moved/charge.ts".to_string(),
                previous_filename: Some("services/billing/src/charge.ts".to_string()),
                status: "renamed".to_string(),
                patch: None,
            }],
            false,
        );
        assert_eq!(touched(&[billing()], &changed), [billing()]);
    }

    #[test]
    fn the_most_touched_service_comes_first() {
        assert_eq!(
            touched(
                &[billing(), checkout()],
                &changed_files(&[
                    "services/billing/a.ts",
                    "services/checkout/a.ts",
                    "services/checkout/b.ts",
                ])
            ),
            [checkout(), billing()]
        );
    }

    const PROJECT: Uuid = Uuid::from_u128(0x5d6e7f80_1111_4222_8333_444455556666);
    const WEB: Uuid = Uuid::from_u128(0x5d6e7f80_2222_4222_8333_444455556666);
    const API: Uuid = Uuid::from_u128(0x5d6e7f80_3333_4222_8333_444455556666);
    const STOREFRONT: Uuid = Uuid::from_u128(0x7c8d9e0f_1a2b_4c3d_8e4f_5a6b7c8d9e0f);
    const BACKOFFICE: Uuid = Uuid::from_u128(0x7c8d9e0f_1a2b_4c3d_8e4f_000000000002);

    fn repository(id: Uuid, name: &str) -> ResolvableRepository {
        ResolvableRepository {
            id,
            name: name.to_string(),
            organization_name: "acme".to_string(),
            repository_name: name.to_string(),
        }
    }

    fn web() -> ResolvableRepository {
        repository(WEB, "storefront-web")
    }
    fn api() -> ResolvableRepository {
        repository(API, "checkout-api")
    }

    fn application(id: Uuid, app_identifier: &str, name: &str) -> RumApplicationFacts {
        RumApplicationFacts {
            id,
            name: name.to_string(),
            app_identifier: app_identifier.to_string(),
        }
    }

    fn storefront() -> RumApplicationFacts {
        application(STOREFRONT, "storefront-web", "Storefront")
    }
    fn backoffice() -> RumApplicationFacts {
        application(BACKOFFICE, "backoffice-ui", "backoffice-ui")
    }

    fn of_repository(
        id: Uuid,
        repositories: &[ResolvableRepository],
        applications: &[RumApplicationFacts],
        services: &[ScopedService],
    ) -> Vec<(Uuid, String, Option<String>)> {
        find_rum_applications_of_repository(id, repositories, applications, services)
            .into_iter()
            .map(|found| (found.id, found.name, found.path_in_repository))
            .collect()
    }

    #[test]
    fn an_app_identifier_that_names_the_repository_makes_it_the_front_end_its_folder_not_known() {
        assert_eq!(
            of_repository(WEB, &[web(), api()], &[storefront(), backoffice()], &[]),
            [(STOREFRONT, "Storefront".to_string(), None)]
        );
        // Another repository's application is not this one's.
        assert_eq!(
            of_repository(API, &[web(), api()], &[storefront()], &[]),
            []
        );
    }

    #[test]
    fn an_app_identifier_that_names_a_service_the_repository_serves_takes_its_folder() {
        let source_maps = ScopedService {
            name: "Storefront-Web".to_string(),
            ..service(9, Some("apps/storefront"))
        };
        assert_eq!(
            of_repository(
                API,
                &[web(), api()],
                &[storefront()],
                &[billing(), source_maps]
            ),
            [(
                STOREFRONT,
                "Storefront".to_string(),
                Some("apps/storefront".to_string())
            )]
        );
    }

    #[test]
    fn the_projects_only_repository_is_every_applications_front_end() {
        assert_eq!(
            of_repository(API, &[api()], &[storefront(), backoffice()], &[])
                .into_iter()
                .map(|(id, _, _)| id)
                .collect::<Vec<_>>(),
            [STOREFRONT, BACKOFFICE]
        );
    }

    #[test]
    fn an_app_identifier_that_names_no_repository_exactly_of_several_names_none() {
        let other = Uuid::from_u128(3);
        assert_eq!(
            of_repository(
                WEB,
                &[web(), api()],
                &[application(other, "storefront", "storefront")],
                &[]
            ),
            []
        );
    }

    #[test]
    fn with_no_app_identifier_its_name_is_what_the_repository_is_named_like() {
        let other = Uuid::from_u128(4);
        assert_eq!(
            of_repository(
                WEB,
                &[web(), api()],
                &[application(other, "", "Storefront Web")],
                &[]
            ),
            [(other, "Storefront Web".to_string(), None)]
        );
        // Neither: named so, the only repository's still.
        assert_eq!(
            of_repository(WEB, &[web()], &[application(other, " ", "")], &[]),
            [(other, UNNAMED_APPLICATION.to_string(), None)]
        );
    }

    #[test]
    fn each_application_once_its_name_one_line() {
        let found = of_repository(
            WEB,
            &[web()],
            &[
                RumApplicationFacts {
                    name: "Store\nfront".to_string(),
                    ..storefront()
                },
                storefront(),
            ],
            &[],
        );
        assert_eq!(found, [(STOREFRONT, "Store front".to_string(), None)]);
    }

    fn rum(id: &str, path: Option<&str>) -> RumApplicationOfRepository {
        RumApplicationOfRepository {
            id: Uuid::new_v4(),
            name: id.to_string(),
            path_in_repository: path.map(ToString::to_string),
        }
    }

    fn front_ends(path: &str, applications: &[RumApplicationOfRepository]) -> Vec<String> {
        front_end_applications(path, applications)
            .into_iter()
            .map(|application| application.name.clone())
            .collect()
    }

    #[test]
    fn a_file_under_an_applications_known_folder_is_that_applications_the_deepest_first() {
        let applications = [
            rum("unplaced", None),
            rum("placed", Some("apps/backoffice")),
            rum("deeper", Some("apps/backoffice/admin")),
        ];
        assert_eq!(
            front_ends("apps/backoffice/src/login.ts", &applications),
            ["placed"]
        );
        assert_eq!(
            front_ends("apps/backoffice/admin/users.tsx", &applications),
            ["deeper"]
        );
        // A folder is a whole segment.
        assert_eq!(
            front_ends(
                "apps/backoffice-v2/src/a.ts",
                &[rum("placed", Some("apps/backoffice"))]
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_file_under_no_known_folder_may_be_each_unplaced_applications_never_guessed_away() {
        let unplaced = rum("unplaced", None);
        let placed = rum("placed", Some("apps/backoffice"));
        assert_eq!(
            front_ends("src/checkout/payment.js", &[unplaced, placed.clone()]),
            ["unplaced"]
        );
        assert_eq!(
            front_ends("src/checkout/payment.js", &[placed]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_file_only_a_server_runs_is_no_front_ends_whatever_its_folder() {
        let applications = [
            rum("unplaced", None),
            rum("placed", Some("apps/backoffice")),
        ];
        for extension in [
            "py", "rb", "php", "go", "ex", "exs", "erl", "pl", "jl", "hs", "clj", "groovy",
        ] {
            let path = format!("apps/backoffice/server/app.{extension}");
            assert!(SERVER_ONLY_EXTENSIONS.contains(&extension));
            assert_eq!(front_ends(&path, &applications), Vec::<String>::new());
            assert!(!may_be_front_end(&path), "{path}");
        }
        assert!(!may_be_front_end("api/app.PY"));
        for path in [
            "web/src/session.ts",
            "web/src/Session.tsx",
            "web/src/session.js",
            "web/src/App.vue",
            "web/src/Session.svelte",
            "ios/Session.swift",
            "android/app/src/main/java/Session.kt",
            "android/app/src/main/java/Session.java",
            "ios/Session.m",
            "mobile/lib/session.dart",
            "maui/Session.cs",
            "WEB/SRC/SESSION.TS",
        ] {
            assert!(may_be_front_end(path), "{path}");
            assert_eq!(front_ends(path, &[rum("unplaced", None)]), ["unplaced"]);
        }
    }

    /// Reads that count what they were asked.
    struct Reads {
        services: AtomicUsize,
        applications: AtomicUsize,
        repositories: AtomicUsize,
        rows: Vec<RumApplicationFacts>,
        fail_applications_once: AtomicUsize,
    }

    impl Reads {
        fn new(rows: Vec<RumApplicationFacts>) -> Self {
            Self {
                services: AtomicUsize::new(0),
                applications: AtomicUsize::new(0),
                repositories: AtomicUsize::new(0),
                rows,
                fail_applications_once: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl ScopeReads for Reads {
        async fn repository_services(
            &self,
            _project_id: Uuid,
            code_repository_id: Uuid,
        ) -> Result<RepositoryServices, DbError> {
            self.services.fetch_add(1, Ordering::SeqCst);
            Ok(if code_repository_id == WEB {
                RepositoryServices {
                    repository: Some(web()),
                    services: vec![billing()],
                    gap: None,
                }
            } else {
                RepositoryServices {
                    repository: None,
                    services: Vec::new(),
                    gap: Some(RepositoryServicesGap::RepositoryNotConnected),
                }
            })
        }

        async fn resolvable_repositories(
            &self,
            _project_id: Uuid,
        ) -> Result<Vec<ResolvableRepository>, DbError> {
            self.repositories.fetch_add(1, Ordering::SeqCst);
            Ok(vec![web(), api()])
        }

        async fn rum_applications(
            &self,
            _project_id: Uuid,
        ) -> Result<Vec<RumApplicationFacts>, DbError> {
            self.applications.fetch_add(1, Ordering::SeqCst);
            if self.fail_applications_once.swap(0, Ordering::SeqCst) > 0 {
                return Err(DbError::Database("Postgres is away".to_string()));
            }
            Ok(self.rows.clone())
        }
    }

    #[tokio::test]
    async fn a_repositorys_scope_is_worked_out_once_for_a_while() -> Result<(), DbError> {
        let reads = Arc::new(Reads::new(Vec::new()));
        let scope = ProductionReviewScope::new(reads.clone());
        let first = scope.get(PROJECT, WEB).await?;
        assert_eq!((first.services, first.gap), (vec![billing()], None));
        scope.get(PROJECT, WEB).await?;
        assert_eq!(reads.services.load(Ordering::SeqCst), 1);
        let other = scope.get(PROJECT, API).await?;
        assert_eq!(
            other.gap,
            Some(RepositoryServicesGap::RepositoryNotConnected)
        );
        assert_eq!(reads.services.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn the_rum_applications_are_read_once_for_a_while_and_never_fail() {
        let reads = Arc::new(Reads::new(vec![storefront(), backoffice()]));
        let scope = ProductionReviewScope::new(reads.clone());
        for _ in 0..3 {
            assert_eq!(
                scope.rum_applications(PROJECT, WEB, &[]).await,
                [RumApplicationOfRepository {
                    id: STOREFRONT,
                    name: "Storefront".to_string(),
                    path_in_repository: None,
                }]
            );
        }
        assert_eq!(reads.applications.load(Ordering::SeqCst), 1);
        assert!(scope.rum_applications(PROJECT, API, &[]).await.is_empty());
        assert_eq!(reads.applications.load(Ordering::SeqCst), 2);

        // A project with no RUM application reads no repository.
        let none = Arc::new(Reads::new(Vec::new()));
        let scope = ProductionReviewScope::new(none.clone());
        assert!(scope.rum_applications(PROJECT, WEB, &[]).await.is_empty());
        assert_eq!(none.repositories.load(Ordering::SeqCst), 0);

        // A failed read is none, and asked again on the next review.
        let failing = Arc::new(Reads::new(vec![storefront()]));
        failing.fail_applications_once.store(1, Ordering::SeqCst);
        let scope = ProductionReviewScope::new(failing.clone());
        assert!(scope.rum_applications(PROJECT, WEB, &[]).await.is_empty());
        assert_eq!(scope.rum_applications(PROJECT, WEB, &[]).await.len(), 1);
        assert_eq!(failing.applications.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn what_is_kept_lets_the_oldest_go_once_full() {
        let kept: Kept<usize> = Kept::new();
        for index in 0..=MAX_CACHED_SCOPES {
            kept.keep(format!("repository-{index}"), index);
        }
        assert_eq!(kept.get("repository-0"), None);
        assert_eq!(kept.get("repository-1"), Some(1));
        assert_eq!(
            kept.get(&format!("repository-{MAX_CACHED_SCOPES}")),
            Some(MAX_CACHED_SCOPES)
        );
        kept.keep("repository-1".to_string(), 100);
        assert_eq!(kept.get("repository-1"), Some(100));
        assert_eq!(kept.entries.lock().len(), MAX_CACHED_SCOPES);
    }
}

#[cfg(test)]
#[path = "scope_tests.rs"]
mod coverage_tests;

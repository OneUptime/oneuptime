//! Two servers of one installation on one database, each with connections and hooks of its own.

use super::{
    SsoChange, SsoChangeLock, LONGEST_WAIT, PROJECT_CREATE_WAITS_FOR_SIGN_IN_CHANGE_MESSAGE,
    PROVIDER_CHANGE_IN_PROGRESS_MESSAGE, SIGN_IN_CHANGE_IN_PROGRESS_MESSAGE,
};
use crate::sso_hooks::{
    register_with_lock, LAST_SSO_PROVIDER_MESSAGE, NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE,
    REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE, SERVER_LAST_SSO_PROVIDER_MESSAGE,
    SERVER_REQUIRES_SSO_FOR_NEW_PROJECT_MESSAGE,
};
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::{fresh_database, fresh_pool};
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
};
use ou_testkit::{or_skip, TestPgDatabase};
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type Error = Box<dyn std::error::Error>;
type TestResult<T = ()> = Result<T, Error>;

/// Acme has two providers, Okta and Keycloak. Beta has one, Entra. The server has one, Google, that
/// signs people in to every project, and is attached to both. Ada is in none of the projects.
const RECORDS: &str = r#"
    INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
    VALUES ('00000000-0000-0000-0000-0000000000a1', 1, 'Ada', 'ada@example.com', 'ada', true);

    INSERT INTO "Project" ("_id", "version", "name", "slug")
    VALUES ('00000000-0000-0000-0000-000000000001', 1, 'Acme', 'acme'),
           ('00000000-0000-0000-0000-000000000002', 1, 'Beta', 'beta');

    INSERT INTO "ProjectSSO" ("_id", "version", "projectId", "name", "description",
        "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate")
    SELECT "id"::uuid, 1, "project"::uuid, "name", 'Sign in', 'RSA-SHA256', 'SHA256',
        'https://idp.example.com/saml', 'https://idp.example.com', 'certificate'
    FROM (VALUES
        ('00000000-0000-0000-0000-000000000011', '00000000-0000-0000-0000-000000000001', 'Okta'),
        ('00000000-0000-0000-0000-000000000012', '00000000-0000-0000-0000-000000000002', 'Entra')
    ) AS "providers" ("id", "project", "name");

    INSERT INTO "ProjectOIDC" ("_id", "version", "projectId", "name", "description",
        "discoveryURL", "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName",
        "nameClaimName")
    VALUES ('00000000-0000-0000-0000-000000000013', 1, '00000000-0000-0000-0000-000000000001',
        'Keycloak', 'Sign in', 'https://idp.example.com/.well-known/openid-configuration',
        'https://idp.example.com', 'oneuptime', 'secret', 'openid email profile', 'email',
        'name');

    INSERT INTO "GlobalSSO" ("_id", "version", "name", "description", "signatureMethod",
        "digestMethod", "signOnURL", "issuerURL", "publicCertificate")
    VALUES ('00000000-0000-0000-0000-000000000014', 1, 'Google', 'Sign in', 'RSA-SHA256',
        'SHA256', 'https://idp.example.com/saml', 'https://idp.example.com', 'certificate');

    INSERT INTO "GlobalConfig" ("_id", "version")
    VALUES ('00000000-0000-0000-0000-000000000000', 1) ON CONFLICT ("_id") DO NOTHING;
"#;

/// Acme requires single sign-on, the projects' providers are on, and Google is attached to both.
const AT_FIRST: &str = r#"
    UPDATE "Project" SET "requireSsoForLogin" = ("name" = 'Acme');
    UPDATE "ProjectSSO" SET "isEnabled" = true, "deletedAt" = NULL;
    UPDATE "ProjectOIDC" SET "isEnabled" = true, "deletedAt" = NULL;
    UPDATE "GlobalSSO" SET "isEnabled" = false, "restrictToAttachedProjects" = false;
    UPDATE "GlobalConfig" SET "requireSsoForLogin" = false;
    DELETE FROM "GlobalSSOProject";
    INSERT INTO "GlobalSSOProject" ("_id", "version", "globalSsoId", "projectId")
    VALUES ('00000000-0000-0000-0000-000000000015', 1, '00000000-0000-0000-0000-000000000014',
            '00000000-0000-0000-0000-000000000001'),
           ('00000000-0000-0000-0000-000000000016', 1, '00000000-0000-0000-0000-000000000014',
            '00000000-0000-0000-0000-000000000002');
"#;

const ADA: Uuid = Uuid::from_u128(0xa1);
const ACME: Uuid = Uuid::from_u128(1);
const BETA: Uuid = Uuid::from_u128(2);

/// A change to one record.
#[derive(Debug, Clone, Copy)]
struct Change {
    table: &'static str,
    id: Uuid,
    /// The switch it turns, and to what. Without one it deletes the record.
    switch: Option<(&'static str, bool)>,
}

impl Change {
    const fn turns_off(table: &'static str, id: u128) -> Self {
        Self {
            table,
            id: Uuid::from_u128(id),
            switch: Some(("isEnabled", false)),
        }
    }

    const fn requires_sso(table: &'static str, id: u128) -> Self {
        Self {
            table,
            id: Uuid::from_u128(id),
            switch: Some(("requireSsoForLogin", true)),
        }
    }
}

const OKTA_OFF: Change = Change::turns_off("ProjectSSO", 0x11);
const ENTRA_OFF: Change = Change::turns_off("ProjectSSO", 0x12);
const KEYCLOAK_OFF: Change = Change::turns_off("ProjectOIDC", 0x13);
const KEYCLOAK_DELETED: Change = Change {
    switch: None,
    ..KEYCLOAK_OFF
};
const GOOGLE_OFF: Change = Change::turns_off("GlobalSSO", 0x14);
const GOOGLE_OFF_FOR_BETA: Change = Change::turns_off("GlobalSSOProject", 0x16);
const GOOGLE_TAKEN_FROM_BETA: Change = Change {
    switch: None,
    ..GOOGLE_OFF_FOR_BETA
};
const SSO_FOR_BETA: Change = Change::requires_sso("Project", 2);
const SSO_FOR_EVERYBODY: Change = Change::requires_sso("GlobalConfig", 0);

struct Installation {
    /// The test's own connections.
    pool: PgPool,
    servers: [PgService; 2],
    _database: TestPgDatabase,
}

impl Installation {
    /// One whose first server lets a change wait for `longest_wait`; the second is as every
    /// server is.
    async fn new(longest_wait: Duration) -> TestResult<Option<Self>> {
        let Some(database) = fresh_database().await? else {
            return Ok(None);
        };
        let pool = database.connect().await?;
        sqlx::raw_sql(RECORDS).execute(&pool).await?;
        sqlx::raw_sql(AT_FIRST).execute(&pool).await?;
        let first = server(&database, SsoChangeLock::waiting(longest_wait)).await?;
        let second = server(&database, SsoChangeLock::default()).await?;
        Ok(Some(Self {
            pool,
            servers: [first, second],
            _database: database,
        }))
    }

    async fn run(&self, sql: &'static str) -> TestResult {
        sqlx::raw_sql(sql).execute(&self.pool).await?;
        Ok(())
    }

    /// Saves `first` through one server and, while that is being saved, `second` through the
    /// other. What each of the two was told.
    async fn save_at_once(
        &self,
        first: Change,
        second: Change,
    ) -> TestResult<[Result<u64, DbError>; 2]> {
        let second = save(&self.servers[1], second);
        let (first, second) = self.while_saving(first, second).await?;
        Ok([first, second])
    }

    /// Saves `change` through the first server and does `meanwhile` while that is being saved.
    /// What each of the two was told.
    async fn while_saving<T>(
        &self,
        change: Change,
        meanwhile: impl Future<Output = T>,
    ) -> TestResult<(Result<u64, DbError>, T)> {
        // Somebody works on its record, so it is judged and then waits to be written.
        let mut elsewhere = self.pool.begin().await?;
        let record = format!(
            r#"SELECT 1 FROM "{}" WHERE "_id" = '{}' FOR UPDATE"#,
            change.table, change.id
        );
        sqlx::raw_sql(AssertSqlSafe(record))
            .execute(&mut *elsewhere)
            .await?;
        let saving = save(&self.servers[0], change);
        tokio::pin!(saving);
        tokio::select! {
            told = &mut saving => {
                return Err(format!("{change:?} did not wait to be written: {told:?}").into())
            }
            waits = self.somebody_waits_for("transactionid") => waits?,
        }
        let let_go = async {
            self.somebody_waits_for("advisory").await?;
            elsewhere.rollback().await?;
            Ok::<_, Error>(())
        };
        let (told, meanwhile, let_go) = tokio::join!(saving, meanwhile, let_go);
        let_go?;
        Ok((told, meanwhile))
    }

    /// Waits until a statement in this database waits for a lock of this kind.
    async fn somebody_waits_for(&self, kind: &str) -> TestResult {
        let sql = r#"SELECT EXISTS (SELECT 1 FROM pg_locks JOIN pg_stat_activity USING ("pid")
                     WHERE NOT "granted" AND "locktype" = $1 AND "datname" = current_database())"#;
        for _ in 0..1_000 {
            let waits = sqlx::query_scalar::<_, bool>(sql).bind(kind);
            if waits.fetch_one(&self.pool).await? {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err(format!("nobody waited for a lock of the kind {kind}").into())
    }

    /// The names of `project`'s own providers that are on.
    async fn providers_of(&self, project: Uuid) -> TestResult<Vec<String>> {
        let sql = r#"SELECT "name" FROM "ProjectSSO"
                     WHERE "projectId" = $1 AND "isEnabled" AND "deletedAt" IS NULL
                     UNION SELECT "name" FROM "ProjectOIDC"
                     WHERE "projectId" = $1 AND "isEnabled" AND "deletedAt" IS NULL
                     ORDER BY "name""#;
        let names = sqlx::query_scalar(sql).bind(project);
        Ok(names.fetch_all(&self.pool).await?)
    }

    async fn has_project(&self, name: &str) -> TestResult<bool> {
        let sql = r#"SELECT EXISTS (SELECT 1 FROM "Project" WHERE "name" = $1)"#;
        let found = sqlx::query_scalar(sql).bind(name);
        Ok(found.fetch_one(&self.pool).await?)
    }
}

async fn server(database: &TestPgDatabase, lock: SsoChangeLock) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_with_lock(&mut hooks, lock)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let executor = SqlxPgExecutor::new(database.connect().await?, None);
    Ok(PgService::new(Arc::new(executor), config))
}

async fn save(server: &PgService, change: Change) -> Result<u64, DbError> {
    let table = find_table(change.table).ok_or_else(|| refusal(change.table))?;
    let root = InteractionProps::root();
    let Some((switch, is_on)) = change.switch else {
        let delete_by = DeleteBy::by_id(change.id, root);
        return server.delete_by(table, delete_by).await;
    };
    let data = PgRow::from_iter([(switch.to_string(), Value::Bool(is_on))]);
    let update_by = UpdateBy::by_id(change.id, data, root);
    server.update_by(table, update_by).await
}

/// Ada, who may create projects as everybody may.
fn ada() -> InteractionProps {
    let mut ada = InteractionProps::for_user(ADA.to_string(), None::<String>);
    ada.is_multi_tenant_request = true;
    ada.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    ada
}

/// A server admin, whom the server's own rule does not hold.
fn admin() -> InteractionProps {
    let mut admin = ada();
    admin.is_master_admin = true;
    admin
}

async fn create_project(
    server: &PgService,
    creator: &InteractionProps,
    name: &str,
) -> Result<(), DbError> {
    let table = find_table("Project").ok_or_else(|| refusal("Project"))?;
    let project = PgRow::from_iter([("name".to_string(), Value::String(name.to_string()))]);
    server.create(table, project, creator, Vec::new()).await?;
    Ok(())
}

fn refusal(words: &str) -> DbError {
    DbError::BadData(words.to_string())
}

/// Two people take a project's last two providers away at the same moment, each through another
/// server: the second is told that it is the last one now.
#[tokio::test]
async fn a_projects_last_two_providers_are_not_taken_away_at_once() -> TestResult {
    let installation = or_skip!(Installation::new(LONGEST_WAIT).await?);
    for second in [KEYCLOAK_OFF, KEYCLOAK_DELETED] {
        installation.run(AT_FIRST).await?;
        let told = installation.save_at_once(OKTA_OFF, second).await?;
        let last = Err(refusal(LAST_SSO_PROVIDER_MESSAGE));
        assert_eq!(told, [Ok(1), last], "{second:?}");
        assert_eq!(installation.providers_of(ACME).await?, ["Keycloak"]);
    }
    Ok(())
}

/// Nor is the last one taken away while single sign-on starts to be required, of the project or
/// of everybody, whichever of the two is saved first.
#[tokio::test]
async fn the_last_provider_is_not_taken_away_as_it_starts_to_be_needed() -> TestResult {
    let installation = or_skip!(Installation::new(LONGEST_WAIT).await?);
    let nobody_in_beta = r#"The project "Beta" has no SSO provider people can sign in with, so requiring SSO for everyone would lock its members out. Turn on a global SSO provider, or an SSO provider in that project, first."#;
    for (first, second, words) in [
        (ENTRA_OFF, SSO_FOR_BETA, NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE),
        (SSO_FOR_BETA, ENTRA_OFF, LAST_SSO_PROVIDER_MESSAGE),
        (ENTRA_OFF, SSO_FOR_EVERYBODY, nobody_in_beta),
        (
            SSO_FOR_EVERYBODY,
            ENTRA_OFF,
            SERVER_LAST_SSO_PROVIDER_MESSAGE,
        ),
    ] {
        installation.run(AT_FIRST).await?;
        let told = installation.save_at_once(first, second).await?;
        assert_eq!(told, [Ok(1), Err(refusal(words))], "{first:?}, {second:?}");
    }
    Ok(())
}

/// Nor are a project's own provider and the server's, whether the server's is turned off or no
/// longer attached to the project.
#[tokio::test]
async fn a_projects_provider_and_the_servers_are_not_taken_away_at_once() -> TestResult {
    let installation = or_skip!(Installation::new(LONGEST_WAIT).await?);
    let nobody_in_beta = r#"This change would leave the project "Beta" with no SSO provider people can sign in with, and it requires SSO. Turn on another SSO provider for it first, or turn off Require SSO to Sign In there."#;
    let for_all = r#"UPDATE "GlobalSSO" SET "isEnabled" = true"#;
    let for_attached =
        r#"UPDATE "GlobalSSO" SET "isEnabled" = true, "restrictToAttachedProjects" = true"#;
    for (google, first, second, words) in [
        (for_all, GOOGLE_OFF, ENTRA_OFF, LAST_SSO_PROVIDER_MESSAGE),
        (for_all, ENTRA_OFF, GOOGLE_OFF, nobody_in_beta),
        (
            for_attached,
            GOOGLE_OFF_FOR_BETA,
            ENTRA_OFF,
            LAST_SSO_PROVIDER_MESSAGE,
        ),
        (for_attached, ENTRA_OFF, GOOGLE_OFF_FOR_BETA, nobody_in_beta),
        (
            for_attached,
            GOOGLE_TAKEN_FROM_BETA,
            ENTRA_OFF,
            LAST_SSO_PROVIDER_MESSAGE,
        ),
        (
            for_attached,
            ENTRA_OFF,
            GOOGLE_TAKEN_FROM_BETA,
            nobody_in_beta,
        ),
    ] {
        installation.run(AT_FIRST).await?;
        installation
            .run(r#"UPDATE "Project" SET "requireSsoForLogin" = true"#)
            .await?;
        installation.run(google).await?;
        let told = installation.save_at_once(first, second).await?;
        assert_eq!(told, [Ok(1), Err(refusal(words))], "{first:?}, {second:?}");
    }
    Ok(())
}

/// A change that waits too long for another is refused, and nothing of it is saved. It goes
/// through once the other is done, or its server has stopped.
#[tokio::test]
async fn a_change_that_waits_too_long_is_refused_and_saves_nothing() -> TestResult {
    let installation = or_skip!(Installation::new(Duration::from_millis(100)).await?);
    let [impatient, patient] = &installation.servers;
    let elsewhere = SsoChangeLock::default();

    let beta = HashSet::from([BETA]);
    let held = elsewhere
        .hold(&installation.pool, SsoChange::Projects(&beta))
        .await?;
    let told = save(impatient, ENTRA_OFF).await;
    assert_eq!(told, Err(refusal(PROVIDER_CHANGE_IN_PROGRESS_MESSAGE)));
    let told = save(impatient, SSO_FOR_EVERYBODY).await;
    assert_eq!(told, Err(refusal(SIGN_IN_CHANGE_IN_PROGRESS_MESSAGE)));
    assert_eq!(installation.providers_of(BETA).await?, ["Entra"]);
    // Another project's change does not wait for this one's.
    assert_eq!(save(impatient, OKTA_OFF).await, Ok(1));
    drop(held);
    assert_eq!(save(patient, ENTRA_OFF).await, Ok(1));

    installation.run(AT_FIRST).await?;
    let _held = elsewhere
        .hold(&installation.pool, SsoChange::Server)
        .await?;
    let told = save(impatient, OKTA_OFF).await;
    assert_eq!(told, Err(refusal(SIGN_IN_CHANGE_IN_PROGRESS_MESSAGE)));
    assert_eq!(installation.providers_of(ACME).await?, ["Keycloak", "Okta"]);
    installation
        .run(
            r#"SELECT pg_terminate_backend("pid")
               FROM pg_locks JOIN pg_stat_activity USING ("pid")
               WHERE "locktype" = 'advisory' AND "datname" = current_database()"#,
        )
        .await?;
    assert_eq!(save(patient, OKTA_OFF).await, Ok(1));
    Ok(())
}

/// The changes of one server go one after another, whatever they are to: those that wait for
/// another server never have more than one of its connections.
#[tokio::test]
async fn the_changes_of_one_server_wait_for_each_other() -> TestResult {
    let (_database, pool) = or_skip!(fresh_pool().await?);
    let lock = SsoChangeLock::waiting(Duration::from_millis(100));
    let (acme, beta) = (HashSet::from([ACME]), HashSet::from([BETA]));
    let held = lock.hold(&pool, SsoChange::Projects(&acme)).await?;
    let told = lock.hold(&pool, SsoChange::Projects(&beta)).await.err();
    assert_eq!(told, Some(refusal(SIGN_IN_CHANGE_IN_PROGRESS_MESSAGE)));
    drop(held);
    assert!(lock.hold(&pool, SsoChange::Projects(&beta)).await.is_ok());
    Ok(())
}

/// Nobody's providers are read for a new project that nothing requires single sign-on of. A server
/// admin's waits for no change to the server's rules either, which do not hold them.
#[tokio::test]
async fn no_provider_is_read_for_a_new_project_that_needs_no_single_sign_on() -> TestResult {
    let installation = or_skip!(Installation::new(Duration::from_millis(100)).await?);
    let [impatient, _] = &installation.servers;
    installation
        .run(
            r#"ALTER TABLE "ProjectSSO" RENAME TO "ProjectSSOElsewhere";
               ALTER TABLE "GlobalSSO" RENAME TO "GlobalSSOElsewhere""#,
        )
        .await?;
    create_project(impatient, &ada(), "Gamma").await?;
    assert!(installation.has_project("Gamma").await?);

    installation
        .run(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#)
        .await?;
    let lock = SsoChangeLock::default();
    let _held = lock.hold(&installation.pool, SsoChange::Server).await?;
    create_project(impatient, &admin(), "Delta").await?;
    assert!(installation.has_project("Delta").await?);
    Ok(())
}

/// A project that is created as the server starts to require single sign-on of everybody never
/// ends up without a way to sign in: the project is held to the rule, or the rule is refused
/// because of the project.
#[tokio::test]
async fn no_new_project_slips_past_a_rule_that_starts_to_hold() -> TestResult {
    let installation = or_skip!(Installation::new(LONGEST_WAIT).await?);
    let [first, second] = &installation.servers;
    let creator = ada();
    let gamma = create_project(second, &creator, "Gamma");
    let (rule, project) = installation.while_saving(SSO_FOR_EVERYBODY, gamma).await?;
    assert_eq!(rule, Ok(1));
    let words = SERVER_REQUIRES_SSO_FOR_NEW_PROJECT_MESSAGE;
    assert_eq!(project, Err(refusal(words)));
    assert!(!installation.has_project("Gamma").await?);

    // The provider a project requires has to sign people in to it, whoever creates it.
    let table = find_table("Project").ok_or("no such table")?;
    let project = PgRow::from_iter([
        ("name".to_string(), Value::from("Delta")),
        (
            "requireSsoWithSsoProviderId".to_string(),
            Value::from(ENTRA_OFF.id.to_string()),
        ),
    ]);
    let told = second.create(table, project, &admin(), Vec::new()).await;
    let words = REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE;
    assert_eq!(told.err(), Some(refusal(words)));

    installation.run(AT_FIRST).await?;
    let mut elsewhere = installation.pool.begin().await?;
    sqlx::raw_sql(r#"LOCK TABLE "Project" IN SHARE MODE"#)
        .execute(&mut *elsewhere)
        .await?;
    let meanwhile = async {
        installation.somebody_waits_for("relation").await?;
        let let_go = async {
            installation.somebody_waits_for("advisory").await?;
            elsewhere.rollback().await?;
            Ok::<_, Error>(())
        };
        let (told, let_go) = tokio::join!(save(first, SSO_FOR_EVERYBODY), let_go);
        let_go?;
        Ok::<_, Error>(told)
    };
    let (project, rule) = tokio::join!(create_project(second, &creator, "Gamma"), meanwhile);
    assert_eq!(project, Ok(()));
    let rule = rule?;
    assert!(
        matches!(&rule, Err(DbError::BadData(words)) if words.starts_with(r#"The project "Gamma" has no SSO provider"#)),
        "{rule:?}"
    );
    Ok(())
}

/// A new project waits for a change to the server's rules, and such a change for new projects.
/// New projects do not wait for each other.
#[tokio::test]
async fn a_new_project_and_the_rules_it_is_held_to_do_not_change_at_once() -> TestResult {
    let installation = or_skip!(Installation::new(Duration::from_millis(100)).await?);
    let [impatient, patient] = &installation.servers;
    installation
        .run(
            r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true;
               UPDATE "GlobalSSO" SET "isEnabled" = true"#,
        )
        .await?;
    let lock = SsoChangeLock::default();
    let held = lock.hold(&installation.pool, SsoChange::Server).await?;
    let told = create_project(impatient, &ada(), "Gamma").await;
    let words = PROJECT_CREATE_WAITS_FOR_SIGN_IN_CHANGE_MESSAGE;
    assert_eq!(told, Err(refusal(words)));
    assert!(!installation.has_project("Gamma").await?);
    drop(held);

    let mut another = installation.pool.begin().await?;
    lock.hold_for_new_project(&mut another).await?;
    create_project(patient, &ada(), "Gamma").await?;
    let told = save(impatient, GOOGLE_OFF).await;
    assert_eq!(told, Err(refusal(SIGN_IN_CHANGE_IN_PROGRESS_MESSAGE)));
    another.rollback().await?;
    // It is judged with the new project then, which has no provider of its own.
    let told = save(patient, GOOGLE_OFF).await;
    assert!(
        matches!(&told, Err(DbError::BadData(words)) if words.contains(r#"the project "Gamma""#)),
        "{told:?}"
    );
    Ok(())
}

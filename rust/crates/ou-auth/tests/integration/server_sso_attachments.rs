//! A server's own single sign-on provider that signs people in to some projects only: which
//! changes to the projects it is attached to are refused, because they would keep people out of a
//! project, and that every server is told of the others.

use async_trait::async_trait;
use ou_auth::sso_hooks::{register_sso_model_hooks, ATTACHMENT_TEAMS_PROJECT_MESSAGE};
use ou_auth::sso_provider_writes::register_sign_in_rule_announcements;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, DbError, DeleteBy, InteractionProps,
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ALPHA: Uuid = Uuid::from_u128(0x1);
const BETA: Uuid = Uuid::from_u128(0x2);
const GAMMA: Uuid = Uuid::from_u128(0x3);
const ALPHAS_TEAM: Uuid = Uuid::from_u128(0x11);
const GAMMAS_TEAM: Uuid = Uuid::from_u128(0x13);
/// The server's provider, of either kind, that signs people in to Alpha and Beta.
const CORP: Uuid = Uuid::from_u128(0x21);
/// One that is off.
const SPARE: Uuid = Uuid::from_u128(0x22);
const FOR_ALPHA: Uuid = Uuid::from_u128(0x31);
const FOR_BETA: Uuid = Uuid::from_u128(0x32);

/// Three projects, two providers of each kind, and Okta, which is Alpha's own.
const RECORDS: &str = r#"
    INSERT INTO "Project" ("_id", "version", "name", "slug")
    VALUES ('00000000-0000-0000-0000-000000000001', 1, 'Alpha', 'alpha'),
           ('00000000-0000-0000-0000-000000000002', 1, 'Beta', 'beta'),
           ('00000000-0000-0000-0000-000000000003', 1, 'Gamma', 'gamma');

    INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
    VALUES ('00000000-0000-0000-0000-000000000011', 1, '00000000-0000-0000-0000-000000000001',
            'Members', 'members-of-alpha'),
           ('00000000-0000-0000-0000-000000000013', 1, '00000000-0000-0000-0000-000000000003',
            'Members', 'members-of-gamma');

    INSERT INTO "GlobalSSO" ("_id", "version", "name", "description", "signatureMethod",
        "digestMethod", "signOnURL", "issuerURL", "publicCertificate")
    SELECT "id"::uuid, 1, "name", 'Sign in', 'RSA-SHA256', 'SHA256',
        'https://idp.example.com/saml', 'https://idp.example.com', 'certificate'
    FROM (VALUES ('00000000-0000-0000-0000-000000000021', 'Corp'),
                 ('00000000-0000-0000-0000-000000000022', 'Spare')) AS "providers" ("id", "name");

    INSERT INTO "GlobalOIDC" ("_id", "version", "name", "description", "discoveryURL",
        "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName", "nameClaimName")
    SELECT "id"::uuid, 1, "name", 'Sign in',
        'https://idp.example.com/.well-known/openid-configuration', 'https://idp.example.com',
        'oneuptime', 'secret', 'openid email profile', 'email', 'name'
    FROM (VALUES ('00000000-0000-0000-0000-000000000021', 'Corp'),
                 ('00000000-0000-0000-0000-000000000022', 'Spare')) AS "providers" ("id", "name");

    INSERT INTO "ProjectSSO" ("_id", "version", "projectId", "name", "description",
        "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate")
    VALUES ('00000000-0000-0000-0000-000000000023', 1, '00000000-0000-0000-0000-000000000001',
        'Okta', 'Sign in', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/saml',
        'https://idp.example.com', 'certificate');

    INSERT INTO "GlobalConfig" ("_id", "version")
    VALUES ('00000000-0000-0000-0000-000000000000', 1) ON CONFLICT ("_id") DO NOTHING;
"#;

/// Nobody has to sign in with single sign-on, and all providers are off.
const AT_FIRST: &str = r#"
    UPDATE "Project" SET "requireSsoForLogin" = false, "requireSsoWithSsoProviderId" = NULL;
    UPDATE "GlobalConfig" SET "requireSsoForLogin" = false;
    UPDATE "ProjectSSO" SET "isEnabled" = false;
    UPDATE "GlobalSSO" SET "isEnabled" = false, "restrictToAttachedProjects" = true;
    UPDATE "GlobalOIDC" SET "isEnabled" = false, "restrictToAttachedProjects" = true;
    DELETE FROM "GlobalSSOProjectTeam";
    DELETE FROM "GlobalSSOProject";
    DELETE FROM "GlobalOIDCProjectTeam";
    DELETE FROM "GlobalOIDCProject";
"#;

/// The tables of one kind of the server's providers.
#[derive(Debug, Clone, Copy)]
struct Kind {
    providers: &'static str,
    attachments: &'static str,
    /// The column of an attachment that names its provider.
    provider: &'static str,
    /// The column of a team of an attachment that names the attachment.
    attachment: &'static str,
}

const KINDS: [Kind; 2] = [
    Kind {
        providers: "GlobalSSO",
        attachments: "GlobalSSOProject",
        provider: "globalSsoId",
        attachment: "globalSsoProjectId",
    },
    Kind {
        providers: "GlobalOIDC",
        attachments: "GlobalOIDCProject",
        provider: "globalOidcId",
        attachment: "globalOidcProjectId",
    },
];

/// Who has to sign in with single sign-on.
#[derive(Debug, Clone, Copy)]
enum Rule {
    Nobody,
    /// Everybody in this project.
    Project(&'static str),
    /// Everybody in Alpha, with Corp.
    AlphaWithCorp,
    /// Everybody in Alpha, which has a provider of its own.
    AlphaWithItsOwn,
    /// Everybody on the server.
    Server,
}

impl Rule {
    fn sql(self) -> String {
        match self {
            Self::Nobody => String::new(),
            Self::Project(name) => format!(
                r#"UPDATE "Project" SET "requireSsoForLogin" = true WHERE "name" = '{name}'"#
            ),
            Self::AlphaWithCorp => format!(
                r#"UPDATE "Project" SET "requireSsoForLogin" = true,
                       "requireSsoWithSsoProviderId" = '{CORP}' WHERE "name" = 'Alpha'"#
            ),
            Self::AlphaWithItsOwn => format!(
                r#"{}; UPDATE "ProjectSSO" SET "isEnabled" = true"#,
                Self::Project("Alpha").sql()
            ),
            Self::Server => r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#.to_string(),
        }
    }
}

/// What is done to attachments of Corp's.
#[derive(Debug, Clone, Copy)]
enum Change {
    Off,
    On,
    ToProject(Uuid),
    ToProjectWithTeam(Uuid, Uuid),
    ToProvider(Uuid),
    Team(Uuid),
    Delete,
    /// As the job does that empties the bin.
    Purge,
}

impl Change {
    /// What an update writes; a delete writes nothing.
    fn data(self, kind: Kind) -> Option<Map<String, Value>> {
        let data = match self {
            Self::Off => json!({ "isEnabled": false }),
            Self::On => json!({ "isEnabled": true }),
            Self::ToProject(project) => json!({ "projectId": project }),
            Self::ToProjectWithTeam(project, team) => {
                json!({ "projectId": project, "teams": [team] })
            }
            Self::ToProvider(provider) => json!({ (kind.provider): provider }),
            Self::Team(team) => json!({ "teams": [team] }),
            Self::Delete | Self::Purge => return None,
        };
        data.as_object().cloned()
    }

    /// Whether it changes whom the provider signs in, not only which teams they join.
    fn is_of_sign_in(self) -> bool {
        !matches!(self, Self::Team(_))
    }
}

#[derive(Debug, Default)]
struct Told(Mutex<Vec<AccessChange>>);

#[async_trait]
impl AccessChangeAnnouncer for Told {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().push(change);
    }
}

struct Server {
    pool: PgPool,
    service: PgService,
    /// What the servers were told.
    told: Arc<Told>,
}

impl Server {
    async fn new(pool: PgPool) -> TestResult<Self> {
        sqlx::raw_sql(RECORDS).execute(&pool).await?;
        let mut hooks = PgHookRegistry::new();
        register_sso_model_hooks(&mut hooks)?;
        let relay = AccessChangeRelay::new();
        let told = Arc::new(Told::default());
        relay.relay_to(told.clone());
        register_sign_in_rule_announcements(&mut hooks, &relay)?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        Ok(Self {
            service: PgService::new(executor, config),
            pool,
            told,
        })
    }

    async fn run(&self, sql: String) -> TestResult {
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// `rule` holds, and Corp, of this kind, signs people in to Alpha and Beta.
    async fn begin(&self, kind: Kind, rule: Rule) -> TestResult {
        let Kind {
            providers,
            attachments,
            provider,
            ..
        } = kind;
        self.run(AT_FIRST.to_string()).await?;
        self.run(format!(
            r#"UPDATE "{providers}" SET "isEnabled" = true WHERE "_id" = '{CORP}';
               INSERT INTO "{attachments}" ("_id", "version", "{provider}", "projectId")
               VALUES ('{FOR_ALPHA}', 1, '{CORP}', '{ALPHA}'), ('{FOR_BETA}', 1, '{CORP}', '{BETA}')"#
        ))
        .await?;
        self.run(rule.sql()).await?;
        self.told.0.lock().clear();
        Ok(())
    }

    /// Has `change` made to the attachments `ids`.
    async fn save(&self, kind: Kind, ids: &[Uuid], change: Change) -> Result<u64, DbError> {
        let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let query = Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        )]);
        let missing = || DbError::BadData(format!("no table {}", kind.attachments));
        let table = find_table(kind.attachments).ok_or_else(missing)?;
        let root = InteractionProps::root();
        let Some(data) = change.data(kind) else {
            let delete_by = DeleteBy::new(query, root);
            return match change {
                Change::Purge => self.service.hard_delete_by(table, delete_by).await,
                _ => self.service.delete_by(table, delete_by).await,
            };
        };
        let update_by = UpdateBy::new(query, data, root);
        self.service.update_by(table, update_by).await
    }

    /// The attachments: the project, its provider, whether it is on, and the projects of the
    /// teams people join.
    async fn attachments(&self, kind: Kind) -> TestResult<Vec<String>> {
        let Kind {
            providers,
            attachments,
            provider,
            attachment,
        } = kind;
        let sql = format!(
            r#"SELECT concat_ws(' ', p."name", s."name",
                   CASE WHEN a."isEnabled" THEN 'on' ELSE 'off' END,
                   (SELECT 'team of ' || string_agg(o."name", ', ') FROM "{attachments}Team" j
                    JOIN "Team" t ON t."_id" = j."teamId"
                    JOIN "Project" o ON o."_id" = t."projectId" WHERE j."{attachment}" = a."_id"))
               FROM "{attachments}" a
               JOIN "Project" p ON p."_id" = a."projectId"
               JOIN "{providers}" s ON s."_id" = a."{provider}"
               WHERE a."deletedAt" IS NULL ORDER BY a."_id""#
        );
        let rows = sqlx::query_scalar(AssertSqlSafe(sql));
        Ok(rows.fetch_all(&self.pool).await?)
    }

    /// Has `change` made to `ids` while `rule` holds, and checks that it is saved and every
    /// server told of it, or that it is refused and nothing is different.
    async fn check(&self, kind: Kind, case: Case) -> TestResult {
        let Case(rule, ids, change, expected) = case;
        let case = format!("{} {case:?}", kind.attachments);
        self.begin(kind, rule).await?;
        let saved = self.save(kind, ids, change).await;
        let attachments = self.attachments(kind).await?;
        let told = std::mem::take(&mut *self.told.0.lock());
        match expected {
            Ok(expected) => {
                assert_eq!(saved, Ok(ids.len() as u64), "{case}");
                assert_eq!(attachments, expected, "{case}");
                let news = AccessChange::SignInRulesChanged { project_id: None };
                assert_eq!(
                    told,
                    vec![news; usize::from(change.is_of_sign_in())],
                    "{case}"
                );
            }
            Err(words) => {
                assert_eq!(saved, Err(DbError::BadData(words.to_string())), "{case}");
                assert_eq!(attachments, ["Alpha Corp on", "Beta Corp on"], "{case}");
                assert!(told.is_empty(), "{case}");
            }
        }
        Ok(())
    }
}

/// While the rule holds, the change to these attachments of Corp's leaves them so, or is refused
/// in these words.
#[derive(Debug, Clone, Copy)]
struct Case(
    Rule,
    &'static [Uuid],
    Change,
    Result<&'static [&'static str], &'static str>,
);

const NOBODY_IN_ALPHA: &str = r#"This change would leave the project "Alpha" with no SSO provider people can sign in with, and it requires SSO. Turn on another SSO provider for it first, or turn off Require SSO to Sign In there."#;
const ALPHA_ASKS_FOR_CORP: &str = r#"The project "Alpha" requires sign-in with this SSO provider. Require another provider there, or turn off Require SSO to Sign In, first, so people can still sign in."#;
const NOBODY_IN_BETA: &str = r#"This server requires SSO for everyone, and this change would leave the project "Beta" with no SSO provider people can sign in with. Turn on another SSO provider for it first."#;
const NOBODY_IN_EITHER: &str = r#"This server requires SSO for everyone, and this change would leave the projects "Alpha" and "Beta" with no SSO provider people can sign in with. Turn on another SSO provider for them first."#;

/// A project whose people have to sign in with single sign-on keeps the server's provider that
/// they sign in with, unless another is left. What goes through reaches every server at once.
#[tokio::test]
async fn an_attachment_stays_while_a_projects_people_need_it() -> TestResult {
    const ALPHA_REQUIRES_IT: Rule = Rule::Project("Alpha");
    const BOTH: &[Uuid] = &[FOR_ALPHA, FOR_BETA];
    let (_database, pool) = or_skip!(fresh_pool().await?);
    let server = Server::new(pool).await?;
    let cases = [
        // Turned off.
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_ALPHA],
            Change::Off,
            Err(NOBODY_IN_ALPHA),
        ),
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_BETA],
            Change::Off,
            Ok(&["Alpha Corp on", "Beta Corp off"]),
        ),
        // Attached to projects, but on for none, it signs nobody in.
        Case(ALPHA_REQUIRES_IT, BOTH, Change::Off, Err(NOBODY_IN_ALPHA)),
        Case(
            Rule::Nobody,
            BOTH,
            Change::Off,
            Ok(&["Alpha Corp off", "Beta Corp off"]),
        ),
        Case(
            ALPHA_REQUIRES_IT,
            BOTH,
            Change::On,
            Ok(&["Alpha Corp on", "Beta Corp on"]),
        ),
        // Moved to another project, or to a provider that is off.
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_ALPHA],
            Change::ToProject(GAMMA),
            Err(NOBODY_IN_ALPHA),
        ),
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_BETA],
            Change::ToProject(GAMMA),
            Ok(&["Alpha Corp on", "Gamma Corp on"]),
        ),
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_ALPHA],
            Change::ToProvider(SPARE),
            Err(NOBODY_IN_ALPHA),
        ),
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_BETA],
            Change::ToProvider(SPARE),
            Ok(&["Alpha Corp on", "Beta Spare on"]),
        ),
        // Deleted. Attached to no project, it signs people in to every one.
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_ALPHA],
            Change::Delete,
            Err(NOBODY_IN_ALPHA),
        ),
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_ALPHA],
            Change::Purge,
            Err(NOBODY_IN_ALPHA),
        ),
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_BETA],
            Change::Delete,
            Ok(&["Alpha Corp on"]),
        ),
        Case(
            ALPHA_REQUIRES_IT,
            &[FOR_BETA],
            Change::Purge,
            Ok(&["Alpha Corp on"]),
        ),
        Case(ALPHA_REQUIRES_IT, BOTH, Change::Delete, Ok(&[])),
        // Alpha asks for this provider and no other, or has one of its own.
        Case(
            Rule::AlphaWithCorp,
            &[FOR_ALPHA],
            Change::Off,
            Err(ALPHA_ASKS_FOR_CORP),
        ),
        Case(
            Rule::AlphaWithCorp,
            &[FOR_ALPHA],
            Change::Delete,
            Err(ALPHA_ASKS_FOR_CORP),
        ),
        Case(
            Rule::AlphaWithItsOwn,
            &[FOR_ALPHA],
            Change::Off,
            Ok(&["Alpha Corp off", "Beta Corp on"]),
        ),
        Case(
            Rule::AlphaWithItsOwn,
            &[FOR_ALPHA],
            Change::Delete,
            Ok(&["Beta Corp on"]),
        ),
        // The server asks it of every project. Nobody could sign in to Gamma before either.
        Case(Rule::Server, &[FOR_BETA], Change::Off, Err(NOBODY_IN_BETA)),
        Case(
            Rule::Server,
            &[FOR_BETA],
            Change::Delete,
            Err(NOBODY_IN_BETA),
        ),
        Case(Rule::Server, BOTH, Change::Off, Err(NOBODY_IN_EITHER)),
        Case(
            Rule::Project("Gamma"),
            &[FOR_BETA],
            Change::Off,
            Ok(&["Alpha Corp on", "Beta Corp off"]),
        ),
    ];
    for kind in KINDS {
        for case in cases {
            server.check(kind, case).await?;
        }
    }
    Ok(())
}

/// The teams people join are teams of the project the provider is attached to, also as it moves
/// to another one.
#[tokio::test]
async fn an_attachment_has_teams_of_its_own_project_only() -> TestResult {
    let (_database, pool) = or_skip!(fresh_pool().await?);
    let server = Server::new(pool).await?;
    let cases = [
        (
            Change::Team(ALPHAS_TEAM),
            Ok(&["Alpha Corp on team of Alpha", "Beta Corp on"] as &[&str]),
        ),
        (
            Change::Team(GAMMAS_TEAM),
            Err(ATTACHMENT_TEAMS_PROJECT_MESSAGE),
        ),
        (
            Change::ToProjectWithTeam(GAMMA, GAMMAS_TEAM),
            Ok(&["Gamma Corp on team of Gamma", "Beta Corp on"]),
        ),
        (
            Change::ToProjectWithTeam(GAMMA, ALPHAS_TEAM),
            Err(ATTACHMENT_TEAMS_PROJECT_MESSAGE),
        ),
    ];
    for kind in KINDS {
        for (change, expected) in cases {
            let case = Case(Rule::Nobody, &[FOR_ALPHA], change, expected);
            server.check(kind, case).await?;
        }
    }
    Ok(())
}

/// An attachment that was deleted long ago signs nobody in, so its row can go whatever people
/// have to sign in with.
#[tokio::test]
async fn an_attachment_deleted_long_ago_is_purged() -> TestResult {
    let (_database, pool) = or_skip!(fresh_pool().await?);
    let server = Server::new(pool).await?;
    for kind in KINDS {
        server.begin(kind, Rule::Server).await?;
        let attachments = kind.attachments;
        let long_ago = format!(
            r#"UPDATE "{attachments}" SET "deletedAt" = now() - interval '100 days'
               WHERE "_id" = '{FOR_BETA}'"#
        );
        server.run(long_ago).await?;
        let purged = server.save(kind, &[FOR_BETA], Change::Purge).await?;
        assert_eq!(purged, 1, "{attachments}");
        let left = format!(r#"SELECT count(*) FROM "{attachments}""#);
        let left: i64 = sqlx::query_scalar(AssertSqlSafe(left))
            .fetch_one(&server.pool)
            .await?;
        assert_eq!(left, 1, "{attachments}");
    }
    Ok(())
}

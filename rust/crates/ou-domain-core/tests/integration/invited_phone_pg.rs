//! What is typed of somebody with an invitation, on PostgreSQL with the hooks the server has:
//! whose number their phone number becomes and where, and what an invitation is without it
//! (#17460), and the name of their account (#17490).

use super::leaving_a_project_pg::TestResult;
use super::logged::logged_while;
use super::team_memberships_pg::{
    add, add_team, memberships, object, owner, project_and_team, user,
};
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UserPermission,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_model_hooks::ModelHookDeps;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const TYPED: &str = "+1 (415) 555-0161";
const NUMBER: &str = "+14155550161";

/// A person's number in the project: what it is for, the number, whether it is verified, whether
/// an administrator added it, and who did.
type Method = (String, String, bool, bool, Option<Uuid>);

/// A project with a team, on a server that pages the numbers administrators type before their
/// people verify them, so that nobody is sent a code.
struct Acme {
    pool: PgPool,
    service: PgService,
    project: Uuid,
    team: Uuid,
    /// Who owns the project.
    olive: Uuid,
}

impl Acme {
    async fn start(pool: PgPool) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        let postgres = ModelHookDeps::new().with_postgres(pool.clone());
        ou_model_hooks::register_model_hooks(&mut hooks, &postgres)?;
        let incidents = IncidentsHookDeps::new(false).with_postgres(pool.clone());
        ou_domain_incidents::hooks::register_model_hooks(&mut hooks, &incidents)?;
        register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let (project, team) = project_and_team(&pool).await?;
        let olive = user(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        let acme = Self {
            pool,
            service,
            project,
            team,
            olive,
        };
        acme.page_unverified_numbers(true).await?;
        acme.turn_on(true, true).await?;
        Ok(acme)
    }

    async fn page_unverified_numbers(&self, is_allowed: bool) -> TestResult {
        sqlx::query(r#"UPDATE "GlobalConfig" SET "allowUnverifiedAdminPhoneNotifications" = $1"#)
            .bind(is_allowed)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whether the project sends texts, and whether it makes calls.
    async fn turn_on(&self, texts: bool, calls: bool) -> TestResult {
        sqlx::query(
            r#"UPDATE "Project" SET "enableSmsNotifications" = $1, "enableCallNotifications" = $2"#,
        )
        .bind(texts)
        .bind(calls)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    fn olive(&self) -> InteractionProps {
        owner(self.olive, self.project)
    }

    /// Invites somebody to `team` with what `inviter` typed of them, and answers whose the
    /// membership is.
    async fn invite(
        &self,
        team: Uuid,
        inviter: InteractionProps,
        typed: Value,
    ) -> TestResult<Result<Uuid, DbError>> {
        let data = object(json!({ "projectId": self.project, "teamId": team }));
        let mut create = CreateBy::new(data, inviter);
        create.misc_data_props = object(typed);
        let member = match self.service.create_with(memberships()?, create).await {
            Ok(created) => created.record,
            Err(refused) => return Ok(Err(refused)),
        };
        let person = member["userId"].as_str().ok_or("nobody's membership")?;
        Ok(Ok(person.parse()?))
    }

    async fn numbers_of(&self, person: Uuid) -> TestResult<Vec<Method>> {
        Ok(sqlx::query_as(
            r#"SELECT 'texts', "phone", "isVerified", "isAddedByAdmin", "createdByUserId"
               FROM "UserSMS" WHERE "projectId" = $1 AND "userId" = $2
               UNION ALL
               SELECT 'calls', "phone", "isVerified", "isAddedByAdmin", "createdByUserId"
               FROM "UserCall" WHERE "projectId" = $1 AND "userId" = $2
               ORDER BY 1 DESC"#,
        )
        .bind(self.project)
        .bind(person)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The number as Olive's invitation adds it for `channel`.
    fn added_for(&self, channel: &str) -> Method {
        let (channel, number) = (channel.to_string(), NUMBER.to_string());
        (channel, number, false, true, Some(self.olive))
    }

    /// The number an account has, whether an administrator typed it, and who made the account.
    async fn account(
        &self,
        email: &str,
    ) -> TestResult<Option<(Option<String>, bool, Option<Uuid>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "companyPhoneNumber", "isCompanyPhoneNumberAddedByAdmin", "createdByUserId"
               FROM "User" WHERE "email" = $1"#,
        )
        .bind(email)
        .fetch_optional(&self.pool)
        .await?)
    }
}

fn kim(phone: &str) -> Value {
    json!({ "email": "kim@example.com", "name": "Kim", "phone": phone })
}

#[tokio::test]
async fn a_new_persons_number_is_added_for_what_the_project_sends() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let ways = [(true, true), (true, false), (false, true), (false, false)];
    for (at, (texts, calls)) in ways.into_iter().enumerate() {
        acme.turn_on(texts, calls).await?;
        let email = format!("person-{at}@example.com");
        let typed = json!({ "email": email, "phone": TYPED });
        let person = acme.invite(acme.team, acme.olive(), typed).await??;
        let added: Vec<Method> = [("texts", texts), ("calls", calls)]
            .into_iter()
            .filter(|(_, is_on)| *is_on)
            .map(|(channel, _)| acme.added_for(channel))
            .collect();
        assert_eq!(
            acme.numbers_of(person).await?,
            added,
            "texts: {texts}, calls: {calls}"
        );
        let account = (Some(NUMBER.to_string()), true, Some(acme.olive));
        assert_eq!(acme.account(&email).await?, Some(account));
    }

    let typed = json!({ "email": "without@example.com", "phone": " " });
    acme.turn_on(true, true).await?;
    let person = acme.invite(acme.team, acme.olive(), typed).await??;
    assert_eq!(acme.numbers_of(person).await?, []);
    assert_eq!(
        acme.account("without@example.com").await?,
        Some((None, false, Some(acme.olive)))
    );
    Ok(())
}

#[tokio::test]
async fn what_is_no_number_refuses_the_invitation() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    for phone in ["call me", "12345"] {
        let refused = acme.invite(acme.team, acme.olive(), kim(phone)).await?;
        let Err(DbError::BadData(words)) = refused else {
            return Err(format!("{phone}: {refused:?}").into());
        };
        assert_eq!(words, format!("Phone is not in valid format: {phone}"));
    }
    assert_eq!(acme.account("kim@example.com").await?, None);
    let (members, emails): (i64, i64) = sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM "TeamMember"), (SELECT count(*) FROM "EmailLog")"#,
    )
    .fetch_one(&acme.pool)
    .await?;
    assert_eq!((members, emails), (0, 0));
    Ok(())
}

#[tokio::test]
async fn whoever_only_invites_adds_no_number() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let mut inviter = acme.olive();
    for access in inviter.user_tenant_access_permission.values_mut() {
        access.permissions = vec![UserPermission::allow("InviteProjectTeamMembers")];
    }
    let person = acme.invite(acme.team, inviter, kim(TYPED)).await??;
    assert_eq!(acme.numbers_of(person).await?, []);
    Ok(())
}

/// Nobody gives the account of somebody else's a number: its person first joins the project.
#[tokio::test]
async fn an_account_that_was_there_gets_a_number_once_its_person_has_joined() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let teams = [Uuid::new_v4(), Uuid::new_v4()];
    for team in teams {
        add_team(&acme.pool, acme.project, team).await?;
    }
    let (invited, member) = (user(&acme.pool).await?, user(&acme.pool).await?);
    let first_team = (acme.project, acme.team);
    add(&acme.service, first_team, invited, false).await?;
    add(&acme.service, first_team, member, true).await?;
    for team in teams {
        for (person, has_joined) in [(invited, false), (member, true)] {
            let email = format!("{}@example.com", person.simple());
            let typed = json!({ "email": email, "phone": TYPED });
            assert_eq!(acme.invite(team, acme.olive(), typed).await??, person);
            // In the second team too: a number they have is not added again.
            let numbers = if has_joined {
                vec![acme.added_for("texts"), acme.added_for("calls")]
            } else {
                Vec::new()
            };
            assert_eq!(acme.numbers_of(person).await?, numbers);
            assert_eq!(acme.account(&email).await?, Some((None, false, None)));
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_invitation_stands_without_the_number_that_could_not_be_added() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    // A code has to go out now, and this server has no account to send one with.
    acme.page_unverified_numbers(false).await?;
    let (invited, lines) = logged_while(
        "ou_domain_core::hooks",
        acme.invite(acme.team, acme.olive(), kim(TYPED)),
    )
    .await?;
    let person = invited??;
    assert_eq!(acme.numbers_of(person).await?, []);
    let not_added: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("the phone number of an invitation was not added"))
        .collect();
    let [texts, calls] = not_added.as_slice() else {
        return Err(format!("{lines:?}").into());
    };
    assert!(texts.contains("No Twilio account is set up to send SMS."));
    assert!(calls.contains("No Twilio account is set up to make phone calls."));
    Ok(())
}

/// An account that the first invitation made without a name takes the next one's.
#[tokio::test]
async fn an_account_nobody_has_claimed_takes_the_name_of_the_next_invitation() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let another_team = Uuid::new_v4();
    add_team(&acme.pool, acme.project, another_team).await?;
    let unnamed = json!({ "email": "ada@example.com" });
    let ada = acme.invite(acme.team, acme.olive(), unnamed).await??;
    let named = json!({ "email": "ada@example.com", "name": " Ada Lovelace " });
    assert_eq!(acme.invite(another_team, acme.olive(), named).await??, ada);
    // It is written beside the answer.
    let name = async {
        loop {
            let name: Option<String> =
                sqlx::query_scalar(r#"SELECT "name" FROM "User" WHERE "_id" = $1"#)
                    .bind(ada)
                    .fetch_one(&acme.pool)
                    .await?;
            if name.is_some() {
                return Ok::<_, sqlx::Error>(name);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let name = tokio::time::timeout(Duration::from_secs(30), name).await??;
    assert_eq!(name.as_deref(), Some("Ada Lovelace"));
    Ok(())
}

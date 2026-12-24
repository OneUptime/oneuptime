//! How many people a project's plan has room for, when they join by signing in through single
//! sign-on (`SsoTeamMembership.addToTeams`): the plan's seats, and the Free plan's one person.

use ou_auth::pg_store::PgIdentityStore;
use ou_auth::saml::SsoTeamMembershipOutcome::{self, Added, NoRoom};
use ou_auth::store::IdentityStore;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_billing::SubscriptionPlans;
use ou_testkit::or_skip;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The accounts of a server that bills its projects, or bills nobody.
fn accounts(pool: &PgPool, bills: bool) -> PgIdentityStore {
    let mut config = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "seats");
    config.is_billing_enabled = bills;
    let plans = [("SUBSCRIPTION_PLAN_FREE", "Free,price_fm,price_fy,0,0,1,0")];
    PgIdentityStore::new(pool.clone(), &config)
        .with_subscription_plans(SubscriptionPlans::from_env(plans))
}

struct Project<'a> {
    pool: &'a PgPool,
    id: Uuid,
    team: Uuid,
}

impl<'a> Project<'a> {
    /// A project whose row names `plan`, the price it pays and its seats, with `people` in it.
    async fn new(
        pool: &'a PgPool,
        (plan, price, seats): (Option<&str>, Option<&str>, Option<i32>),
        people: usize,
    ) -> TestResult<Self> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project"
               ("_id", "version", "name", "slug", "planName", "paymentProviderPlanId", "seatLimit")
               VALUES ($1, 1, 'Acme', $2, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(format!("acme-{id}"))
        .bind(plan)
        .bind(price)
        .bind(seats)
        .execute(pool)
        .await?;
        let mut project = Self {
            pool,
            id,
            team: Uuid::nil(),
        };
        project.team = project.another_team().await?;
        for _ in 0..people {
            let person = person(pool).await?;
            project.has(person, true).await?;
        }
        Ok(project)
    }

    async fn another_team(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Responders', $3)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(format!("team-{id}"))
        .execute(self.pool)
        .await?;
        Ok(id)
    }

    /// `person` is in its team, or invited to it.
    async fn has(&self, person: Uuid, accepted: bool) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "TeamMember"
               ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, $1, $2, $3, $4)"#,
        )
        .bind(self.id)
        .bind(self.team)
        .bind(person)
        .bind(accepted)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    async fn people(&self) -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT count(DISTINCT "userId") FROM "TeamMember"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.id)
        .fetch_one(self.pool)
        .await?)
    }

    /// `person` signs in through the project's provider, which adds newcomers to `team`.
    async fn joins(
        &self,
        accounts: &PgIdentityStore,
        person: Uuid,
        team: Uuid,
    ) -> TestResult<SsoTeamMembershipOutcome> {
        let (project, person) = (self.id.to_string(), person.to_string());
        Ok(accounts
            .add_user_to_project_teams(&project, &person, &[team.to_string()])
            .await?)
    }
}

async fn person(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
           VALUES ($1, 1, 'Somebody', $2, $3, true)"#,
    )
    .bind(id)
    .bind(format!("{}@example.com", id.simple()))
    .bind(format!("person-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

/// Somebody new joins only a project whose plan has room for one more, on a server that bills its
/// projects; one that bills nobody has room everywhere.
#[tokio::test]
async fn a_newcomer_joins_where_the_plan_has_room() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (billing, not_billing) = (accounts(&pool, true), accounts(&pool, false));
    for (plan, people, outcome) in [
        ((Some("Free"), None, None), 1, NoRoom),
        // The plan is known by its price where the row does not name it.
        ((None, Some("price_fm"), None), 1, NoRoom),
        ((Some("Free"), None, None), 0, Added),
        ((Some("Growth"), Some("price_gm"), None), 3, Added),
        ((Some("Growth"), Some("price_gm"), Some(0)), 3, Added),
        ((Some("Growth"), Some("price_gm"), Some(4)), 3, Added),
        ((Some("Growth"), Some("price_gm"), Some(3)), 3, NoRoom),
    ] {
        let there = format!("{plan:?} with {people}");
        let project = Project::new(&pool, plan, people).await?;
        let newcomer = person(&pool).await?;
        let found = project.joins(&billing, newcomer, project.team).await?;
        assert_eq!(found, outcome, "{there}");
        let joined = i64::from(outcome == Added);
        let people = i64::try_from(people)?;
        assert_eq!(project.people().await?, people + joined, "{there}");

        let found = project.joins(&not_billing, newcomer, project.team).await?;
        assert_eq!(found, Added, "{there}");
        assert_eq!(project.people().await?, people + 1, "{there}");
    }
    Ok(())
}

/// Whoever is counted already, by an invitation too, takes no second seat with another team.
#[tokio::test]
async fn somebody_a_full_project_has_joins_another_of_its_teams() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let accounts = accounts(&pool, true);
    let project = Project::new(&pool, (Some("Growth"), None, Some(2)), 0).await?;
    let (member, invited) = (person(&pool).await?, person(&pool).await?);
    project.has(member, true).await?;
    project.has(invited, false).await?;
    let team = project.another_team().await?;
    for somebody in [member, invited] {
        assert_eq!(project.joins(&accounts, somebody, team).await?, Added);
    }
    let newcomer = person(&pool).await?;
    assert_eq!(project.joins(&accounts, newcomer, team).await?, NoRoom);
    assert_eq!(project.people().await?, 2);
    Ok(())
}

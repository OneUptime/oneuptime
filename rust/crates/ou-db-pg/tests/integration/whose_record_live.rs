//! Whose an open incident, alert or episode is (`whose_record`, #16262), over a real PostgreSQL
//! holding the release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): every way of looking after one, on the record itself and on the
//! episode it is grouped in, for each of the four kinds.

use ou_db_pg::whose_record::{Responder, Whose, WhoseRecord};
use ou_db_pg::{
    find_table, CountBy, FindBy, InteractionProps, PgService, PgServiceConfig, ScopePredicate,
    SqlxPgExecutor,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A kind of record, and the tables that say who looks after one.
#[derive(Debug, Clone, Copy)]
struct Kind {
    table: &'static str,
    key: &'static str,
    /// `Incident` or `Alert`: whose states and severities it has.
    base: &'static str,
    role: Option<&'static str>,
    episode: Option<&'static Kind>,
}

const INCIDENT_EPISODE: Kind = Kind {
    table: "IncidentEpisode",
    key: "incidentEpisodeId",
    base: "Incident",
    role: Some("IncidentEpisodeRoleMember"),
    episode: None,
};
const ALERT_EPISODE: Kind = Kind {
    table: "AlertEpisode",
    key: "alertEpisodeId",
    base: "Alert",
    role: None,
    episode: None,
};
const INCIDENT: Kind = Kind {
    table: "Incident",
    key: "incidentId",
    base: "Incident",
    role: Some("IncidentMember"),
    episode: Some(&INCIDENT_EPISODE),
};
const ALERT: Kind = Kind {
    table: "Alert",
    key: "alertId",
    base: "Alert",
    role: None,
    episode: Some(&ALERT_EPISODE),
};

/// How a record is looked after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    ByThem,
    ByTheirTeam,
    WithARole,
    PagingThem,
    ByThemAndSomebody,
    BySomebody,
    ByAnotherTeam,
    WithSomebodysRole,
    PagingSomebody,
    ByNobody,
    ByThemOnce,
    PagingAnArchivedPolicy,
    PagingADeletedPolicy,
}

impl Held {
    const ALL: [Self; 13] = [
        Self::ByThem,
        Self::ByTheirTeam,
        Self::WithARole,
        Self::PagingThem,
        Self::ByThemAndSomebody,
        Self::BySomebody,
        Self::ByAnotherTeam,
        Self::WithSomebodysRole,
        Self::PagingSomebody,
        Self::ByNobody,
        Self::ByThemOnce,
        Self::PagingAnArchivedPolicy,
        Self::PagingADeletedPolicy,
    ];

    /// Whose a record held so is.
    const fn whose(self) -> Whose {
        match self {
            Self::ByThem
            | Self::ByTheirTeam
            | Self::WithARole
            | Self::PagingThem
            | Self::ByThemAndSomebody => Whose::Theirs,
            Self::BySomebody
            | Self::ByAnotherTeam
            | Self::WithSomebodysRole
            | Self::PagingSomebody => Whose::WaitsForOthers,
            Self::ByNobody
            | Self::ByThemOnce
            | Self::PagingAnArchivedPolicy
            | Self::PagingADeletedPolicy => Whose::Nobodys,
        }
    }

    const fn is_by_role(self) -> bool {
        matches!(self, Self::WithARole | Self::WithSomebodysRole)
    }
}

/// One project, with a person in a team and on duty for a policy, and somebody else in another.
struct World {
    pool: PgPool,
    project: Uuid,
    them: Uuid,
    somebody: Uuid,
    their_team: Uuid,
    another_team: Uuid,
    on_duty: Uuid,
    off_duty: Uuid,
    archived: Uuid,
    deleted: Uuid,
    role: Uuid,
}

async fn insert(pool: &PgPool, table: &str, values: &[(&str, String)]) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let columns: Vec<String> = values
        .iter()
        .map(|(name, _)| format!("\"{name}\""))
        .collect();
    let given: Vec<String> = values
        .iter()
        .map(|(_, value)| format!("'{value}'"))
        .collect();
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "version", {}) VALUES ($1, 1, {})"#,
        columns.join(", "),
        given.join(", "),
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(id)
}

impl World {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let slug = || Uuid::new_v4().to_string();
        let text = |value: &str| value.to_string();
        let project = insert(pool, "Project", &[("name", text("Acme")), ("slug", slug())]).await?;
        let of_project = |name: &str| {
            vec![
                ("projectId", project.to_string()),
                ("name", name.to_string()),
                ("slug", slug()),
            ]
        };
        let mut people = Vec::new();
        for name in ["Ana", "Ben"] {
            let email = format!("{name}@example.test");
            people.push(insert(pool, "User", &[("email", email), ("slug", slug())]).await?);
        }
        let their_team = insert(pool, "Team", &of_project("Checkout")).await?;
        let another_team = insert(pool, "Team", &of_project("Search")).await?;
        let mut policies = Vec::new();
        for name in ["Checkout", "Search", "Old", "Gone"] {
            policies.push(insert(pool, "OnCallDutyPolicy", &of_project(name)).await?);
        }
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicy" SET "isArchived" = "_id" = $1,
                   "deletedAt" = CASE WHEN "_id" = $2 THEN now() END"#,
        )
        .bind(policies[2])
        .bind(policies[3])
        .execute(pool)
        .await?;
        let mut role = of_project("Commander");
        role.push(("color", text("#ef4444")));
        Ok(Self {
            pool: pool.clone(),
            project,
            them: people[0],
            somebody: people[1],
            their_team,
            another_team,
            on_duty: policies[0],
            off_duty: policies[1],
            archived: policies[2],
            deleted: policies[3],
            role: insert(pool, "IncidentRole", &role).await?,
        })
    }

    fn responder(&self) -> Responder {
        Responder {
            user_id: self.them,
            team_ids: vec![self.their_team],
            on_duty_policy_ids: vec![self.on_duty],
        }
    }

    /// The project's first entry of `list`, made when there is none.
    async fn entry_of(&self, list: &str) -> TestResult<Uuid> {
        let found: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{list}" WHERE "projectId" = $1"#
        )))
        .bind(self.project)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(entry) = found {
            return Ok(entry);
        }
        let mut entry = vec![
            ("projectId", self.project.to_string()),
            ("name", "Created".to_string()),
            ("color", "#ef4444".to_string()),
            ("order", "1".to_string()),
        ];
        if list != "AlertState" {
            entry.push(("slug", "created".to_string()));
        }
        insert(&self.pool, list, &entry).await
    }

    /// A record of `kind`, in `episode` when it is in one, that nobody looks after yet.
    async fn record(&self, kind: Kind, title: &str, episode: Option<Uuid>) -> TestResult<Uuid> {
        let base = kind.base;
        let state = self.entry_of(&format!("{base}State")).await?;
        let state_id = format!("current{base}StateId");
        let mut values = vec![
            ("projectId", self.project.to_string()),
            ("title", title.to_string()),
            (state_id.as_str(), state.to_string()),
        ];
        let severity_id = format!("{}SeverityId", base.to_lowercase());
        if let Some(of_episode) = kind.episode {
            let severity = self.entry_of(&format!("{base}Severity")).await?;
            values.push((severity_id.as_str(), severity.to_string()));
            if let Some(episode) = episode {
                values.push((of_episode.key, episode.to_string()));
            }
        }
        if kind.table == "Incident" {
            values.push(("slug", Uuid::new_v4().to_string()));
            values.push(("declaredAt", "2026-12-01T10:00:00Z".to_string()));
        }
        insert(&self.pool, kind.table, &values).await
    }

    /// Has the record looked after as `held` says.
    async fn hold(&self, kind: Kind, record: Uuid, held: Held) -> TestResult {
        let (people, teams) = (
            format!("{}OwnerUser", kind.table),
            format!("{}OwnerTeam", kind.table),
        );
        let named = |column, id: Uuid| {
            vec![
                ("projectId", self.project.to_string()),
                (kind.key, record.to_string()),
                (column, id.to_string()),
            ]
        };
        let paged = match held {
            Held::ByThem => {
                insert(&self.pool, &people, &named("userId", self.them)).await?;
                None
            }
            Held::ByThemAndSomebody => {
                insert(&self.pool, &people, &named("userId", self.them)).await?;
                insert(&self.pool, &people, &named("userId", self.somebody)).await?;
                insert(&self.pool, &teams, &named("teamId", self.another_team)).await?;
                Some(self.off_duty)
            }
            Held::BySomebody => {
                insert(&self.pool, &people, &named("userId", self.somebody)).await?;
                None
            }
            Held::ByThemOnce => {
                let mut once = named("userId", self.them);
                once.push(("deletedAt", "2026-12-01T10:00:00Z".to_string()));
                insert(&self.pool, &people, &once).await?;
                None
            }
            Held::ByTheirTeam => {
                insert(&self.pool, &teams, &named("teamId", self.their_team)).await?;
                None
            }
            Held::ByAnotherTeam => {
                insert(&self.pool, &teams, &named("teamId", self.another_team)).await?;
                None
            }
            Held::WithARole | Held::WithSomebodysRole => {
                let person = if held == Held::WithARole {
                    self.them
                } else {
                    self.somebody
                };
                let mut member = named("userId", person);
                member.push(("incidentRoleId", self.role.to_string()));
                let table = kind.role.ok_or("this kind has no roles")?;
                insert(&self.pool, table, &member).await?;
                None
            }
            Held::PagingThem => Some(self.on_duty),
            Held::PagingSomebody => Some(self.off_duty),
            Held::PagingAnArchivedPolicy => Some(self.archived),
            Held::PagingADeletedPolicy => Some(self.deleted),
            Held::ByNobody => None,
        };
        if let Some(policy) = paged {
            let (table, key) = (kind.table, kind.key);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}OnCallDutyPolicy" ("{key}", "onCallDutyPolicyId")
                   VALUES ($1, $2)"#
            )))
            .bind(record)
            .bind(policy)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// The titles of the records of `kind` that are `whose`, and how many a count finds.
    async fn titles(
        &self,
        kind: Kind,
        whose: Whose,
        responder: Responder,
    ) -> TestResult<(BTreeSet<String>, u64)> {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let table = find_table(kind.table).ok_or("no such table")?;
        let condition =
            WhoseRecord::of(kind.table, whose, responder).ok_or("nobody looks after this kind")?;
        let mut find_by = FindBy::new(Map::new(), InteractionProps::root());
        find_by.select = Some(Map::from_iter([("title".to_string(), json!(true))]));
        find_by
            .narrowed_by
            .push(ScopePredicate::Whose(condition.clone()));
        let found = service.find_with(table, find_by).await?;
        let titles = found
            .rows
            .iter()
            .filter_map(|row| row.get("title").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        let mut count_by = CountBy::new(Map::new(), InteractionProps::root());
        count_by.narrowed_by.push(ScopePredicate::Whose(condition));
        let counted = service.count_with(table, count_by, None, false).await?;
        Ok((titles, counted.count))
    }
}

/// Every way of looking after a record of `kind`, on the record itself and on its episode, and
/// whose it leaves the record.
async fn every_way_of_holding(kind: Kind) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let mut held_by: Vec<(String, Whose)> = Vec::new();
    for held in Held::ALL {
        if kind.role.is_some() || !held.is_by_role() {
            let title = format!("{held:?}");
            let record = world.record(kind, &title, None).await?;
            world.hold(kind, record, held).await?;
            held_by.push((title, held.whose()));
        }
        let Some(episode) = kind.episode.copied() else {
            continue;
        };
        if episode.role.is_some() || !held.is_by_role() {
            let title = format!("Episode {held:?}");
            let grouped_in = world.record(episode, &title, None).await?;
            world.hold(episode, grouped_in, held).await?;
            world.record(kind, &title, Some(grouped_in)).await?;
            held_by.push((title, held.whose()));
        }
    }
    // Somebody else's, in an episode of theirs: the episode's people answer for all of it.
    if let Some(episode) = kind.episode.copied() {
        let title = "Of somebody, in their episode".to_string();
        let grouped_in = world.record(episode, &title, None).await?;
        world.hold(episode, grouped_in, Held::ByTheirTeam).await?;
        let record = world.record(kind, &title, Some(grouped_in)).await?;
        world.hold(kind, record, Held::BySomebody).await?;
        held_by.push((title, Whose::Theirs));
    }

    let expected = |is_asked: fn(Whose) -> bool| -> BTreeSet<String> {
        held_by
            .iter()
            .filter(|(_, whose)| is_asked(*whose))
            .map(|(title, _)| title.clone())
            .collect()
    };
    for (whose, is_asked) in [
        (
            Whose::Theirs,
            (|whose| whose == Whose::Theirs) as fn(Whose) -> bool,
        ),
        (Whose::Nobodys, |whose| whose == Whose::Nobodys),
        (Whose::WaitsForThem, |whose| whose != Whose::WaitsForOthers),
        (Whose::WaitsForOthers, |whose| {
            whose == Whose::WaitsForOthers
        }),
    ] {
        let (titles, count) = world.titles(kind, whose, world.responder()).await?;
        assert_eq!(titles, expected(is_asked), "{} {whose:?}", kind.table);
        assert_eq!(count, titles.len() as u64, "{} {whose:?}", kind.table);
    }

    // Somebody in no team and on duty for nothing has what names them, and what is nobody's.
    let alone = Responder {
        user_id: world.them,
        team_ids: Vec::new(),
        on_duty_policy_ids: Vec::new(),
    };
    let (theirs, _) = world.titles(kind, Whose::Theirs, alone.clone()).await?;
    assert!(theirs.contains("ByThem"), "{theirs:?}");
    assert!(!theirs.contains("ByTheirTeam"), "{theirs:?}");
    assert!(!theirs.contains("PagingThem"), "{theirs:?}");
    let (waiting, _) = world.titles(kind, Whose::WaitsForThem, alone).await?;
    assert!(waiting.contains("ByNobody"), "{waiting:?}");
    assert!(!waiting.contains("PagingThem"), "{waiting:?}");
    Ok(())
}

#[tokio::test]
async fn whose_an_incident_is_live() -> TestResult {
    every_way_of_holding(INCIDENT).await
}

#[tokio::test]
async fn whose_an_alert_is_live() -> TestResult {
    every_way_of_holding(ALERT).await
}

#[tokio::test]
async fn whose_an_incident_episode_is_live() -> TestResult {
    every_way_of_holding(INCIDENT_EPISODE).await
}

#[tokio::test]
async fn whose_an_alert_episode_is_live() -> TestResult {
    every_way_of_holding(ALERT_EPISODE).await
}

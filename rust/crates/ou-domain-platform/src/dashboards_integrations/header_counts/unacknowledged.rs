//! What nobody has acknowledged yet, in every project a person is in: how much there is of each
//! kind the bell counts (#16253), and how much of it waits for others alone (#16262).

use super::*;
use futures::future::try_join_all;
use ou_db_pg::whose_record::{Responder, Whose, WhoseRecord};
use ou_db_pg::{CountBy, ScopePredicate};
use ou_domain_incidents::responders::{projects_with, Responders};
use ou_domain_incidents::state::DomainError;
use uuid::Uuid;

/// A kind of record the bell counts until somebody acknowledges it.
#[derive(Debug, Clone, Copy)]
struct BellKind {
    table: &'static str,
    /// The state a record of it is in: the relation, whose column adds `Id`.
    state: &'static str,
    state_table: &'static str,
    /// What the answer names its counts by: `incidentsCount`.
    name: &'static str,
}

const BELL_KINDS: [BellKind; 4] = [
    BellKind {
        table: "Incident",
        state: "currentIncidentState",
        state_table: "IncidentState",
        name: "incidents",
    },
    BellKind {
        table: "Alert",
        state: "currentAlertState",
        state_table: "AlertState",
        name: "alerts",
    },
    BellKind {
        table: "AlertEpisode",
        state: "currentAlertState",
        state_table: "AlertState",
        name: "alertEpisodes",
    },
    BellKind {
        table: "IncidentEpisode",
        state: "currentIncidentState",
        state_table: "IncidentState",
        name: "incidentEpisodes",
    },
];

/// How much of what is not acknowledged is somebody else's to pick up, and how much is nobody's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Split {
    for_others: u64,
    without_owner: u64,
}

/// What is not acknowledged of one kind. Without a split, all of it waits for the reader: a bell
/// that does not know whose an incident is must not make less of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Unacknowledged {
    total: u64,
    split: Option<Split>,
}

/// The counts of the kinds a request asks for.
#[derive(Debug, Default)]
pub(super) struct BellCounts(Vec<(BellKind, Unacknowledged)>);

impl BellCounts {
    /// Nothing of any kind: the answer of a server without a database.
    pub(super) fn none() -> Self {
        Self(BELL_KINDS.map(|kind| (kind, Default::default())).into())
    }

    /// Writes the counts into the answer: `incidentsCount` and, where it is known whose they are,
    /// `incidentsForOthersCount` and `incidentsWithoutOwnerCount`.
    pub(super) fn write_into(&self, answer: &mut Map<String, Value>) {
        for (BellKind { name, .. }, counted) in &self.0 {
            answer.insert(format!("{name}Count"), json!(counted.total));
            if let Some(split) = counted.split {
                answer.insert(format!("{name}ForOthersCount"), json!(split.for_others));
                answer.insert(
                    format!("{name}WithoutOwnerCount"),
                    json!(split.without_owner),
                );
            }
        }
    }

    /// Counts what nobody has acknowledged in the projects `props` reaches, of the kinds `asked`
    /// names or, without any named, of every one: a header that heard an alert change asks for
    /// the alerts alone.
    pub(super) async fn read(
        service: &PgService,
        responders: Option<&dyn Responders>,
        props: &InteractionProps,
        asked: Option<&Vec<Value>>,
    ) -> Result<Self, PlatformError> {
        let is_asked =
            |kind: &BellKind| asked.is_none_or(|asked| asked.contains(&json!(kind.name)));
        let kinds: Vec<BellKind> = BELL_KINDS.into_iter().filter(is_asked).collect();
        let project_ids = unique_caller_project_ids(props);
        let created_in = |state_table| {
            let is_read = kinds.iter().any(|kind| kind.state_table == state_table);
            let project_ids = &project_ids;
            async move {
                if is_read {
                    resolve_created_state_ids(service, state_table, project_ids).await
                } else {
                    Ok(None)
                }
            }
        };
        let (incident_states, alert_states) =
            tokio::try_join!(created_in("IncidentState"), created_in("AlertState"))
                .map_err(map_db_error)?;
        // A kind no state of any project starts is not there to count.
        let queries: Vec<Option<Map<String, Value>>> = kinds
            .iter()
            .map(|kind| match kind.state_table {
                "IncidentState" => not_acknowledged(kind, incident_states.as_deref()),
                _ => not_acknowledged(kind, alert_states.as_deref()),
            })
            .collect();

        let totals = kinds.iter().zip(&queries).map(|(kind, query)| {
            count_or_zero_if_unauthorized(move || async move {
                let Some(query) = query else { return Ok(0) };
                let table = db_table(kind.table)?;
                let counted = service.count_by(table, query.clone(), None, props, false);
                Ok(counted.await?.count)
            })
        });
        let mut counts: Vec<Unacknowledged> = try_join_all(totals)
            .await?
            .into_iter()
            .map(|total| Unacknowledged { total, split: None })
            .collect();

        let person = props
            .signed_in_person()
            .and_then(|id| Uuid::parse_str(id.trim()).ok());
        if let Some((person, responders)) = person.zip(responders) {
            let waiting = kinds
                .iter()
                .zip(queries)
                .zip(&mut counts)
                .filter(|(_, counted)| counted.total > 0)
                .filter_map(|((kind, query), counted)| Some((kind, query?, counted)))
                .collect();
            if let Err(error) = split(service, responders, props, person, waiting).await {
                tracing::warn!(%error, "The bell cannot tell whose the open work is, and shows all of it as the reader's.");
            }
        }
        Ok(Self(kinds.into_iter().zip(counts).collect()))
    }
}

/// The records of `kind` that nobody has acknowledged: in one of the `created` states or, where
/// no project's could be read, in one flagged so. `None` where no state is.
fn not_acknowledged(kind: &BellKind, created: Option<&[String]>) -> Option<Map<String, Value>> {
    match created {
        Some([]) => None,
        Some(ids) => {
            let column = format!("{}Id", kind.state);
            Some(Map::from_iter([(column, includes_value(ids))]))
        }
        None => Some(json_object([(
            kind.state,
            json!({ "isCreatedState": true }),
        )])),
    }
}

/// Splits every kind of `waiting` by whom it waits for. Nothing is split when it cannot be told of
/// one of them.
async fn split(
    service: &PgService,
    responders: &dyn Responders,
    props: &InteractionProps,
    person: Uuid,
    waiting: Vec<(&BellKind, Map<String, Value>, &mut Unacknowledged)>,
) -> Result<(), DomainError> {
    let projects = waiting.iter().map(|(kind, query, _)| async move {
        projects_with(service, db_table(kind.table)?, query.clone(), props).await
    });
    let mut projects = try_join_all(projects).await?.concat();
    projects.sort_unstable();
    projects.dedup();
    let responder = &responders.responder(person, &projects).await?;

    let splits = waiting.iter().map(|(kind, query, _)| async move {
        let count = |whose| count_whose(service, kind, query, props, whose, responder);
        let (for_others, without_owner) =
            tokio::try_join!(count(Whose::WaitsForOthers), count(Whose::Nobodys))?;
        Ok::<_, DomainError>(Split {
            for_others,
            without_owner,
        })
    });
    let splits = try_join_all(splits).await?;
    for ((_, _, counted), split) in waiting.into_iter().zip(splits) {
        counted.split = Some(split);
    }
    Ok(())
}

/// How many of the records `query` finds are `whose`, for `responder`.
async fn count_whose(
    service: &PgService,
    kind: &BellKind,
    query: &Map<String, Value>,
    props: &InteractionProps,
    whose: Whose,
    responder: &Responder,
) -> Result<u64, DbError> {
    let condition = WhoseRecord::of(kind.table, whose, responder.clone())
        .ok_or_else(|| DbError::Database(format!("Nobody looks after a {}", kind.table)))?;
    let mut count_by = CountBy::new(query.clone(), props.clone());
    count_by.narrowed_by.push(ScopePredicate::Whose(condition));
    let counted = service.count_with(db_table(kind.table)?, count_by, None, false);
    Ok(counted.await?.count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission};
    use sqlx::PgPool;
    use std::collections::HashMap;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn written(counts: &BellCounts) -> Value {
        let mut answer = Map::new();
        counts.write_into(&mut answer);
        Value::Object(answer)
    }

    #[test]
    fn a_count_without_a_split_says_nothing_of_whose_it_is() {
        assert_eq!(
            written(&BellCounts::none()),
            json!({
                "incidentsCount": 0,
                "alertsCount": 0,
                "alertEpisodesCount": 0,
                "incidentEpisodesCount": 0
            })
        );
        let split = Some(Split {
            for_others: 3,
            without_owner: 1,
        });
        assert_eq!(
            written(&BellCounts(vec![(
                BELL_KINDS[1],
                Unacknowledged { total: 5, split }
            )])),
            json!({
                "alertsCount": 5,
                "alertsForOthersCount": 3,
                "alertsWithoutOwnerCount": 1
            })
        );
    }

    /// Whoever is asked about answers for one team, or for nothing the server can tell.
    struct InTeam(Option<Uuid>);

    #[async_trait::async_trait]
    impl Responders for InTeam {
        async fn responder(
            &self,
            person: Uuid,
            projects: &[Uuid],
        ) -> Result<Responder, DomainError> {
            let team = self
                .0
                .filter(|_| !projects.is_empty())
                .ok_or_else(|| DomainError::Internal("no connection".to_string()))?;
            Ok(Responder {
                user_id: person,
                team_ids: vec![team],
                on_duty_policy_ids: Vec::new(),
            })
        }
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
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "version", {}) VALUES ($1, 1, {})"#,
            columns.join(", "),
            given.join(", "),
        )))
        .bind(id)
        .execute(pool)
        .await?;
        Ok(id)
    }

    /// A project, the reader in one of its teams and somebody in another.
    struct Seeded {
        project: Uuid,
        person: Uuid,
        team: Uuid,
        another_team: Uuid,
        severity: Uuid,
        created: Uuid,
        acknowledged: Uuid,
        pool: PgPool,
    }

    impl Seeded {
        async fn new(pool: &PgPool) -> TestResult<Self> {
            let slug = || ("slug", Uuid::new_v4().to_string());
            let named = |name: &str| ("name", name.to_string());
            let project = insert(pool, "Project", &[named("Acme"), slug()]).await?;
            let of_project = ("projectId", project.to_string());
            let email = ("email", "ana@example.test".to_string());
            let color = ("color", "#ef4444".to_string());
            let order = |place: u8| ("order", place.to_string());
            let team = |name| [of_project.clone(), named(name), slug()];
            let state = |name, place, flag| {
                [
                    of_project.clone(),
                    named(name),
                    color.clone(),
                    order(place),
                    (flag, true.to_string()),
                ]
            };
            let severity = [
                of_project.clone(),
                named("High"),
                slug(),
                color.clone(),
                order(1),
            ];
            let seeded = Self {
                project,
                person: insert(pool, "User", &[email, slug()]).await?,
                team: insert(pool, "Team", &team("Checkout")).await?,
                another_team: insert(pool, "Team", &team("Search")).await?,
                severity: insert(pool, "AlertSeverity", &severity).await?,
                created: insert(pool, "AlertState", &state("Created", 1, "isCreatedState")).await?,
                acknowledged: insert(
                    pool,
                    "AlertState",
                    &state("Acknowledged", 2, "isAcknowledgedState"),
                )
                .await?,
                pool: pool.clone(),
            };
            let mut incident_state = state("Created", 1, "isCreatedState").to_vec();
            incident_state.push(slug());
            insert(pool, "IncidentState", &incident_state).await?;
            Ok(seeded)
        }

        /// An alert in `state`, or a grouping of alerts, that `team` owns if anybody does.
        async fn alert(&self, table: &str, state: Uuid, team: Option<Uuid>) -> TestResult {
            let of_project = ("projectId", self.project.to_string());
            let mut values = vec![
                of_project.clone(),
                ("title", "Checkout is slow".to_string()),
                ("currentAlertStateId", state.to_string()),
            ];
            if table == "Alert" {
                values.push(("alertSeverityId", self.severity.to_string()));
            }
            let alert = insert(&self.pool, table, &values).await?;
            let Some(team) = team else {
                return Ok(());
            };
            let key = if table == "Alert" {
                "alertId"
            } else {
                "alertEpisodeId"
            };
            let owned = [
                of_project,
                (key, alert.to_string()),
                ("teamId", team.to_string()),
            ];
            insert(&self.pool, &format!("{table}OwnerTeam"), &owned).await?;
            Ok(())
        }

        /// The reader, across their projects, holding `permission` in this one.
        fn reader(&self, permission: &str) -> InteractionProps {
            InteractionProps {
                user_type: UserType::User,
                user_id: Some(self.person.to_string()),
                is_multi_tenant_request: true,
                user_global_access_permission: Some(UserGlobalAccessPermission {
                    project_ids: vec![self.project.to_string()],
                    global_permissions: Vec::new(),
                }),
                user_tenant_access_permission: HashMap::from([(
                    self.project.to_string(),
                    UserTenantAccessPermission {
                        permissions: vec![UserPermission::allow(permission)],
                        is_sso_sign_in_awaited: false,
                    },
                )]),
                ..InteractionProps::default()
            }
        }
    }

    /// The bell's counts of one project: what is not acknowledged, how much of it waits for others
    /// alone and how much is nobody's - and all of it as the reader's where that cannot be told.
    #[tokio::test]
    async fn the_bell_counts_whose_the_unacknowledged_work_is_live() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let seeded = Seeded::new(&pool).await?;
        let (team, another_team) = (Some(seeded.team), Some(seeded.another_team));
        for (table, state, owner) in [
            ("Alert", seeded.created, team),
            ("Alert", seeded.created, team),
            ("Alert", seeded.created, another_team),
            ("Alert", seeded.created, None),
            ("Alert", seeded.acknowledged, team),
            ("Alert", seeded.acknowledged, None),
            ("AlertEpisode", seeded.created, another_team),
        ] {
            seeded.alert(table, state, owner).await?;
        }
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let theirs = InTeam(team);
        let member = seeded.reader("ProjectMember");
        let read = async |responders: Option<&dyn Responders>,
                          props: &InteractionProps,
                          asked: Option<Vec<Value>>| {
            BellCounts::read(&service, responders, props, asked.as_ref())
                .await
                .map(|counts| written(&counts))
        };

        assert_eq!(
            read(Some(&theirs), &member, None).await?,
            json!({
                "incidentsCount": 0,
                "alertsCount": 4,
                "alertsForOthersCount": 1,
                "alertsWithoutOwnerCount": 1,
                "alertEpisodesCount": 1,
                "alertEpisodesForOthersCount": 1,
                "alertEpisodesWithoutOwnerCount": 0,
                "incidentEpisodesCount": 0
            })
        );
        // A header that heard an alert change asks for the alerts alone.
        assert_eq!(
            read(Some(&theirs), &member, Some(vec![json!("alerts")])).await?,
            json!({
                "alertsCount": 4,
                "alertsForOthersCount": 1,
                "alertsWithoutOwnerCount": 1
            })
        );

        // Whose it is cannot be told: the counts are there, and nothing is made less of.
        let counted = json!({
            "incidentsCount": 0,
            "alertsCount": 4,
            "alertEpisodesCount": 1,
            "incidentEpisodesCount": 0
        });
        let key = InteractionProps {
            api_key_name: Some("Deploy bot".to_string()),
            ..member.clone()
        };
        assert_eq!(read(Some(&InTeam(None)), &member, None).await?, counted);
        assert_eq!(read(None, &member, None).await?, counted);
        assert_eq!(read(Some(&theirs), &key, None).await?, counted);

        // A reader of alerts alone is told of alerts alone, and nothing is refused.
        assert_eq!(
            read(Some(&theirs), &seeded.reader("AlertViewer"), None).await?["alertsCount"],
            4
        );
        assert_eq!(
            read(Some(&theirs), &seeded.reader("IncidentViewer"), None).await?,
            written(&BellCounts::none())
        );
        Ok(())
    }
}

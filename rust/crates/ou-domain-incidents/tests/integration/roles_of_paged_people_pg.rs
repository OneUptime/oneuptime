//! The incident role an on-call policy gives the people it pages (#17008).

use crate::on_call_world::{
    run_sql, signed_in, without_links, Kind, Level, OnCallWorld, Severity, State, TestResult, ADA,
    BOB, CAT, DAN, EVE, PROJECT, TEAM,
};
use serde_json::json;
use uuid::Uuid;

/// Who holds a role: the role's name, and the person's first name.
type Holder = (String, String);

/// A role of the project's incidents, which one person or several can hold.
pub(crate) async fn role(
    w: &OnCallWorld,
    name: &str,
    is_primary: bool,
    is_for_many: bool,
) -> TestResult<Uuid> {
    let role = Uuid::new_v4();
    run_sql(
        &w.pool,
        format!(
            r##"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color", "isPrimaryRole", "canAssignMultipleUsers")
               VALUES ('{role}', 1, '{PROJECT}', '{name}', '{role}', '#2563eb', {is_primary}, {is_for_many})"##
        ),
    )
    .await?;
    Ok(role)
}

/// Has `policy` give `role` to whom it pages.
async fn give(w: &OnCallWorld, policy: Uuid, role: Uuid) -> TestResult {
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "OnCallDutyPolicy" SET "incidentRoleId" = '{role}' WHERE "_id" = '{policy}'"#
        ),
    )
    .await
}

/// Who holds which role on an incident or an incident episode, by role and name.
async fn holders(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<Holder>> {
    let (table, column) = if kind == Kind::Incident {
        ("IncidentMember", "incidentId")
    } else {
        ("IncidentEpisodeRoleMember", "incidentEpisodeId")
    };
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT role."name", split_part(person."name", ' ', 1)
           FROM "{table}" held
           JOIN "IncidentRole" role ON role."_id" = held."incidentRoleId"
           JOIN "User" person ON person."_id" = held."userId"
           WHERE held."{column}" = $1 AND held."deletedAt" IS NULL
           ORDER BY 1, 2"#
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

fn hold<const N: usize>(holders: [(&str, &str); N]) -> [Holder; N] {
    holders.map(|(role, person)| (role.to_string(), person.to_string()))
}

/// What the incident's feed says of its roles, the first entry first.
async fn told(w: &OnCallWorld, incident: Uuid) -> TestResult<Vec<String>> {
    let entries: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'IncidentMemberAdded'
           ORDER BY "postedAt", "createdAt""#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    Ok(entries.iter().map(|entry| without_links(entry)).collect())
}

/// How often the incident's feed says that `policy` gave `person` the role of Service Owner.
fn times_told(told: &[String], policy: &str, person: &str) -> usize {
    let opening =
        format!("👤 On-Call Policy **{policy}** added **{person}** as **Service Owner** to ");
    told.iter()
        .filter(|entry| entry.starts_with(&opening))
        .count()
}

/// Opens a record that names `policies`, and waits until they paged and all that follows is done.
async fn open(w: &OnCallWorld, kind: Kind, policies: &[Uuid]) -> TestResult<Uuid> {
    let record = w.open(kind, Severity::Critical, policies).await?;
    w.levels_paged().await?;
    w.settle().await;
    Ok(record)
}

/// Everybody a policy pages is given its role once, at each level, and the feed names the
/// policy. Nobody is told of the role by email: their page told them of the incident.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everybody_a_policy_pages_is_given_its_role() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let owner = role(&w, "Service Owner", false, true).await?;
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 5), (&[CAT], 5)])
        .await?;
    give(&w, policy, owner).await?;
    let nobodys = w.policy("Nobody's", &[(&[DAN], 5)]).await?;

    let incident = open(&w, Kind::Incident, &[policy, nobodys]).await?;
    assert_eq!(
        holders(&w, Kind::Incident, incident).await?,
        hold([("Service Owner", "Ada"), ("Service Owner", "Bob")])
    );
    w.run_job(6).await?;
    w.levels_paged().await?;
    // Whoever starts the policy again pages its first level again.
    w.start_policy(Kind::Incident, incident, policy, &signed_in(DAN))
        .await?;
    w.levels_paged().await?;
    w.settle().await;
    assert_eq!(
        holders(&w, Kind::Incident, incident).await?,
        hold([
            ("Service Owner", "Ada"),
            ("Service Owner", "Bob"),
            ("Service Owner", "Cat")
        ])
    );
    let told = told(&w, incident).await?;
    for person in ["Ada Lovelace", "Bob Kahn", "Cat Stevens"] {
        assert_eq!(times_told(&told, "Payments", person), 1, "{told:#?}");
    }
    assert_eq!(told.len(), 3, "{told:#?}");
    let to_be_told: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "IncidentMember" WHERE NOT COALESCE("isMemberNotified", FALSE)"#,
    )
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(to_be_told, 0);
    Ok(())
}

/// A policy that pages about an episode gives its role on the episode and on each of its
/// incidents.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_role_given_on_an_episode_is_given_on_its_incidents() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let owner = role(&w, "Service Owner", false, true).await?;
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    give(&w, policy, owner).await?;
    let incidents = [
        w.open(Kind::Incident, Severity::Critical, &[]).await?,
        w.open(Kind::Incident, Severity::Low, &[]).await?,
    ];
    let episode = w.open_episode_of(Kind::Incident, &incidents, &[]).await?;
    w.start_policy(Kind::IncidentEpisode, episode, policy, &signed_in(DAN))
        .await?;
    w.levels_paged().await?;
    w.run_job(6).await?;
    w.levels_paged().await?;
    w.settle().await;

    let both = hold([("Service Owner", "Ada"), ("Service Owner", "Bob")]);
    assert_eq!(holders(&w, Kind::IncidentEpisode, episode).await?, both);
    for incident in incidents {
        assert_eq!(holders(&w, Kind::Incident, incident).await?, both);
        let told = told(&w, incident).await?;
        assert_eq!(times_told(&told, "Payments", "Ada Lovelace"), 1, "{told:?}");
        assert_eq!(times_told(&told, "Payments", "Bob Kahn"), 1, "{told:?}");
        assert_eq!(told.len(), 2, "{told:?}");
    }
    Ok(())
}

/// A role that takes one person goes to whoever is paged first, also when a whole team is paged,
/// or two policies page at the same moment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_role_for_one_person_goes_to_whoever_is_paged_first() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let team = w.team("Payments", &[CAT, ADA, BOB]).await?;
    for (name, is_primary) in [("Incident Commander", true), ("Service Owner", false)] {
        let role = role(&w, name, is_primary, false).await?;
        let of_team = w
            .policy_of(
                "Team",
                &[Level {
                    teams: &[team],
                    minutes: 5,
                    ..Level::default()
                }],
            )
            .await?;
        let of_dan = w.policy("Dan", &[(&[DAN], 5)]).await?;
        give(&w, of_team, role).await?;
        give(&w, of_dan, role).await?;
        for _ in 0..5 {
            let incident = open(&w, Kind::Incident, &[of_team]).await?;
            let first: String = sqlx::query_scalar(
                r#"SELECT split_part(person."name", ' ', 1) FROM "UserOnCallLog" page
                   JOIN "User" person ON person."_id" = page."userId"
                   WHERE page."triggeredByIncidentId" = $1 ORDER BY page."createdAt" LIMIT 1"#,
            )
            .bind(incident)
            .fetch_one(&w.pool)
            .await?;
            assert_eq!(
                holders(&w, Kind::Incident, incident).await?,
                hold([(name, &first)])
            );

            let incident = open(&w, Kind::Incident, &[of_team, of_dan]).await?;
            let holders = holders(&w, Kind::Incident, incident).await?;
            assert_eq!(holders.len(), 1, "{holders:?}");
        }
    }
    Ok(())
}

/// Bob cannot be paged for a moment, and the level stops there. The job of the next minute goes
/// on with it, and Ada, who was paged before, is given the role with him.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_that_stopped_part_way_gives_everybody_its_role() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let owner = role(&w, "Service Owner", false, true).await?;
    let policy = w.policy("Payments", &[(&[ADA, BOB], 30)]).await?;
    give(&w, policy, owner).await?;
    run_sql(
        &w.pool,
        format!(
            r#"CREATE SEQUENCE pages_of_bob;
               CREATE FUNCTION refuse_the_first() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN
                   IF nextval('pages_of_bob') = 1 THEN
                       RAISE EXCEPTION 'the connection was lost';
                   END IF;
                   RETURN NEW;
               END $$;
               CREATE TRIGGER refuse_the_first BEFORE INSERT ON "UserOnCallLog"
               FOR EACH ROW WHEN (NEW."userId" = '{BOB}')
               EXECUTE FUNCTION refuse_the_first()"#
        ),
    )
    .await?;
    let kind = Kind::Incident;
    let incident = w.open(kind, Severity::Critical, &[policy]).await?;
    assert_eq!(w.wait_for_people(kind, incident, 1).await?, ["Ada"]);
    w.settle().await;
    w.run_job(1).await?;
    w.levels_paged().await?;
    w.settle().await;
    assert_eq!(w.people_notified(kind, incident).await?, ["Ada", "Bob"]);
    assert_eq!(
        holders(&w, kind, incident).await?,
        hold([("Service Owner", "Ada"), ("Service Owner", "Bob")])
    );
    Ok(())
}

/// Observers are kept informed, and take no part.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observers_are_given_no_role() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let owner = role(&w, "Service Owner", false, true).await?;
    let observers = w.policy("Observers", &[(&[ADA], 5)]).await?;
    let responders = w.policy("Responders", &[(&[BOB], 5)]).await?;
    give(&w, observers, owner).await?;
    give(&w, responders, owner).await?;
    let rule = w
        .on_call_rule(
            Kind::Incident,
            "Keep informed",
            "Right Away",
            Severity::Critical,
            &[observers],
        )
        .await?;
    run_sql(
        &w.pool,
        format!(r#"UPDATE "IncidentOnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{rule}'"#),
    )
    .await?;
    let incident = open(&w, Kind::Incident, &[responders]).await?;
    let mut paged = w.people_notified(Kind::Incident, incident).await?;
    paged.sort();
    assert_eq!(paged, ["Ada", "Bob"]);
    assert_eq!(
        holders(&w, Kind::Incident, incident).await?,
        hold([("Service Owner", "Bob")])
    );
    Ok(())
}

/// Whoever acknowledges an incident first is its commander, also when their page gave them a
/// role on it, or on an episode it is in; not when they hold a role of their own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_acknowledges_takes_command_though_their_page_gave_them_a_role() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    role(&w, "Incident Commander", true, false).await?;
    let responder = role(&w, "Responder", false, true).await?;
    let scribe = role(&w, "Scribe", false, true).await?;
    let policy = w.policy("Payments", &[(&[ADA, BOB], 5)]).await?;
    give(&w, policy, responder).await?;
    let paged = [("Responder", "Ada"), ("Responder", "Bob")];

    // By the page about the incident, and by one about its episode.
    let of_page = open(&w, Kind::Incident, &[policy]).await?;
    let in_episode = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    let episode = w
        .open_episode_of(Kind::Incident, &[in_episode], &[])
        .await?;
    w.start_policy(Kind::IncidentEpisode, episode, policy, &signed_in(DAN))
        .await?;
    w.levels_paged().await?;
    w.settle().await;
    for incident in [of_page, in_episode] {
        assert_eq!(
            holders(&w, Kind::Incident, incident).await?,
            hold(paged),
            "before"
        );
        w.move_to(
            Kind::Incident,
            incident,
            State::Acknowledged,
            &signed_in(ADA),
        )
        .await?;
        w.settle().await;
        assert_eq!(
            holders(&w, Kind::Incident, incident).await?,
            hold([("Incident Commander", "Ada"), paged[0], paged[1]])
        );
    }

    // Bob took a part by hand.
    let incident = open(&w, Kind::Incident, &[policy]).await?;
    w.create_row(
        "IncidentMember",
        json!({
            "projectId": PROJECT,
            "incidentId": incident,
            "userId": BOB,
            "incidentRoleId": scribe,
        }),
    )
    .await?;
    w.move_to(
        Kind::Incident,
        incident,
        State::Acknowledged,
        &signed_in(BOB),
    )
    .await?;
    w.settle().await;
    assert_eq!(
        holders(&w, Kind::Incident, incident).await?,
        hold([paged[0], paged[1], ("Scribe", "Bob")])
    );
    Ok(())
}

/// Eve was invited, and has not joined the project. A policy that names her gives its role to
/// Ada alone, and Eve is not made commander by acknowledging.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn somebody_who_has_not_joined_the_project_is_given_no_role() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    role(&w, "Incident Commander", true, false).await?;
    let owner = role(&w, "Service Owner", false, true).await?;
    w.add_to_team(TEAM, EVE, false).await?;
    let policy = w.policy("Payments", &[(&[EVE, ADA], 5)]).await?;
    give(&w, policy, owner).await?;
    let kind = Kind::Incident;
    let incident = open(&w, kind, &[policy]).await?;
    let episode = open(&w, Kind::IncidentEpisode, &[policy]).await?;
    w.move_to(kind, incident, State::Acknowledged, &signed_in(EVE))
        .await?;
    w.settle().await;
    let adas = hold([("Service Owner", "Ada")]);
    assert_eq!(holders(&w, kind, incident).await?, adas);
    assert_eq!(holders(&w, Kind::IncidentEpisode, episode).await?, adas);
    // Dan, who has, is.
    let incident = open(&w, kind, &[policy]).await?;
    w.move_to(kind, incident, State::Acknowledged, &signed_in(DAN))
        .await?;
    w.settle().await;
    assert_eq!(
        holders(&w, kind, incident).await?,
        hold([("Incident Commander", "Dan"), ("Service Owner", "Ada")])
    );
    Ok(())
}

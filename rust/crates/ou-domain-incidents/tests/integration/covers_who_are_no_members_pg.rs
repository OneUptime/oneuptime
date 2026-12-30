//! A cover whom nothing pages: somebody only invited to the project, or gone from it (#22214).
//! Whoever they were to cover for is paged, so everything that says who is on call names them, and
//! they hear that they stay on call, and why, as the cover would have begun.

use crate::archived_policies_pg::{
    hand_over, hear_of_shifts, on_call_for, on_call_in, on_call_time, run, told, NOBODY,
};
use crate::changes_tried_again_pg::in_place_of;
use crate::joined_and_left_pg::Teams;
use crate::on_call_world::{
    run_sql, without_links, Kind, Level, Severity, TestResult, ADA, BOB, CAT, DAN, EVE, FAY,
    PROJECT, TEAM,
};
use crate::policies_of_one_schedule_pg::{news, Nights, NIGHTS, OVERRIDE, SILENCE};
use crate::schedule_handoff_pg::said_of;
use axum::http::Method;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_domain_incidents::policy_runs::schedule_handoff::HandoffDeps;
use ou_domain_incidents::policy_runs::schedule_roster::run_refresh_handoff_time;
use ou_domain_incidents::who_is_told::levels::LevelReader;
use ou_domain_incidents::who_is_told::targets::{NotPaged, ReachedThrough};
use ou_workers::notices_on_their_way;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// What `person` is told as they stay on call for each of `policies`.
fn still(person: &str, policies: &[&str]) -> Vec<(String, String)> {
    policies
        .iter()
        .map(|policy| told(person, &format!("You are still on-call for {policy}")))
        .collect()
}

/// `line` without its links, and with "…" for each moment in it.
fn read(line: &str) -> String {
    let mut said = String::new();
    let line = without_links(line);
    let mut rest = line.as_str();
    while let Some((before, moment)) = rest.split_once("{{DATE(") {
        said.push_str(before);
        said.push('…');
        let time = moment.split_once("{{TIME(").map_or("", |(_, time)| time);
        rest = time.split_once("}}").map_or("", |(_, after)| after);
    }
    said + rest
}

impl Nights {
    /// The schedule, with Eve only invited to the project under the name typed for her.
    async fn with_eve_invited() -> TestResult<Option<Self>> {
        let Some(nights) = Self::new().await? else {
            return Ok(None);
        };
        nights.w.add_to_team(TEAM, EVE, false).await?;
        let name =
            format!(r#"UPDATE "TeamMember" SET "inviteeName" = 'Eve C.' WHERE "userId" = '{EVE}'"#);
        run_sql(&nights.w.pool, name).await?;
        hear_of_shifts(&nights.w, &[EVE]).await?;
        Ok(Some(nights))
    }

    /// What the channels of Payments, and those of Search, were told since the last look, as Slack
    /// has it, each line once.
    fn lines(&self) -> [Vec<String>; 2] {
        let posted = self.channels.take();
        [self.payments, self.search].map(|policy| {
            let mut lines: Vec<String> = said_of(&posted, policy)
                .into_iter()
                .map(|(.., in_slack, _)| read(&in_slack))
                .collect();
            lines.dedup();
            lines
        })
    }

    /// How many schedules the job that hands them over looks at, at `at`.
    async fn looked_at(&self, at: DateTime<Utc>) -> TestResult<u64> {
        let looked_at = AtomicU64::new(0);
        run(&self.w, async |deps: &HandoffDeps<'_>| {
            let count = run_refresh_handoff_time(deps, at, &|| false).await?;
            looked_at.store(count, Ordering::SeqCst);
            Ok(count)
        })
        .await?;
        Ok(looked_at.into_inner())
    }

    /// Who is on call in Nights over the day from now, as the timeline draws it: each with whom
    /// they cover for.
    async fn on_the_timeline(&self) -> TestResult<Vec<(String, Option<String>)>> {
        let at = |hours: i64| {
            let at = Utc::now() + Duration::hours(hours);
            at.to_rfc3339_opts(SecondsFormat::Secs, true)
        };
        let path = format!("/on-call-schedule-timeline?from={}&to={}", at(0), at(20));
        let answer = self.w.request(ADA, Method::GET, &path).await?;
        let shifts = answer["schedules"][0]["shifts"]
            .as_array()
            .ok_or("a list of shifts")?;
        let id = |value: &serde_json::Value| value.as_str().map(str::to_string);
        Ok(shifts
            .iter()
            .map(|shift| {
                let covered = id(&shift["override"]["originalUserId"]);
                (id(&shift["userId"]).unwrap_or_default(), covered)
            })
            .collect())
    }
}

/// Bob is on call until tomorrow. Eve, who was only invited, covers for him for two hours of it:
/// from two hours on, until four. Bob has the whole shift, and hears so as Eve's would begin.
#[tokio::test]
async fn whoever_is_away_stays_on_call_while_their_cover_has_not_joined() -> TestResult {
    for (covered_on, stays_for) in [
        (&["Payments"][..], &["Payments"][..]),
        (&["Payments", "Search"], &["Payments", "Search"]),
        (&[NIGHTS], &["Payments", "Search"]),
        (&[], &["Payments", "Search"]),
    ] {
        let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
        let w = &nights.w;
        let now = Utc::now();
        let after = |hours: i64| now + Duration::hours(hours) + Duration::minutes(1);
        nights.covers(covered_on, [EVE, BOB], [2, 4]).await?;
        assert_eq!(
            hand_over(w, after(0)).await?,
            news([(["bob"; 2], "now"), (["cat"; 2], "next")]),
            "{covered_on:?}"
        );
        nights.channels.take();

        assert_eq!(
            hand_over(w, after(2)).await?,
            still("bob", stays_for),
            "{covered_on:?}"
        );
        let why = "Eve C. was to cover for you until ";
        let and_so = ", but hasn&#x27;t joined the project yet, so the pages still go to you.";
        let letters = w.mail.read_by("bob");
        let told_why = |letter: &&String| {
            let said = letter.split_once(why).map(|(_, said)| said);
            said.is_some_and(|said| said.contains(and_so))
        };
        assert_eq!(
            letters.iter().filter(told_why).count(),
            stays_for.len(),
            "{covered_on:?}: {letters:?}"
        );
        let in_channels = ["Payments", "Search"].map(|policy| {
            let line = format!("📞 Bob Kahn is still on call for {policy} until …. **Eve C.** was to cover for Bob Kahn until …, but hasn't joined the project yet.");
            stays_for.contains(&policy).then_some(line)
        });
        assert_eq!(
            nights.lines(),
            in_channels.map(|line| line.into_iter().collect::<Vec<_>>()),
            "{covered_on:?}"
        );
        let in_feeds: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT policy."name", feed."feedInfoInMarkdown"
               FROM "OnCallDutyPolicyFeed" feed
               JOIN "OnCallDutyPolicy" policy ON policy."_id" = feed."onCallDutyPolicyId"
               WHERE feed."feedInfoInMarkdown" LIKE '%still on call%' ORDER BY policy."name""#,
        )
        .fetch_all(&w.pool)
        .await?;
        let policies: Vec<&str> = in_feeds.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(policies, stays_for, "{covered_on:?}: {in_feeds:?}");

        // Everything that says who is on call names Bob.
        assert_eq!(
            on_call_in(w, nights.schedule).await?.as_deref(),
            Some("Bob")
        );
        let both = ["Payments: Bob on Nights", "Search: Bob on Nights"];
        assert_eq!(on_call_time(w).await?, both, "{covered_on:?}");
        let bob_alone = [(BOB.to_string(), None)];
        assert_eq!(nights.on_the_timeline().await?, bob_alone, "{covered_on:?}");

        // He hears of it once, and nothing as it ends.
        assert_eq!(nights.looked_at(after(3)).await?, 0, "{covered_on:?}");
        assert_eq!(hand_over(w, after(3)).await?, NOBODY);
        assert_eq!(hand_over(w, after(5)).await?, NOBODY);
        assert_eq!(nights.lines(), [SILENCE, SILENCE]);
        assert_eq!(
            hand_over(w, after(24)).await?,
            news([
                (["bob"; 2], "no longer"),
                (["cat"; 2], "now"),
                (["fay"; 2], "next")
            ]),
            "{covered_on:?}"
        );
    }
    Ok(())
}

/// Cat's shift begins tomorrow, and Eve, who was only invited, covers for her on Payments.
#[tokio::test]
async fn a_shift_begins_with_why_its_person_was_not_covered() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
    let w = &nights.w;
    nights.covers(&["Payments"], [EVE, CAT], [12, 60]).await?;
    hand_over(w, Utc::now()).await?;
    nights.channels.take();

    let tomorrow = Utc::now() + Duration::days(1);
    assert_eq!(
        hand_over(w, tomorrow).await?,
        news([
            (["bob"; 2], "no longer"),
            (["cat"; 2], "now"),
            (["fay"; 2], "next")
        ])
    );
    let told_why = |letter: &&String| letter.contains("Eve C. was to cover for you until ");
    let letters = w.mail.read_by("cat");
    let now: Vec<&String> = letters
        .iter()
        .filter(|letter| letter.contains("You are now on-call"))
        .collect();
    assert_eq!(now.len(), 2, "{letters:?}");
    assert_eq!(letters.iter().filter(told_why).count(), 1, "{letters:?}");
    assert!(letters
        .iter()
        .filter(told_why)
        .all(|letter| letter.contains("Payments")));
    let [payments, search] = nights.lines();
    assert_eq!(
        payments,
        [
            "📞 Cat Stevens is now on call for Payments until …, then Fay Wray. **Eve C.** was to cover for Cat Stevens until …, but hasn't joined the project yet.",
            "📞 Cat Stevens is now on call for Payments until …. **Eve C.** was to cover for Cat Stevens until …, but hasn't joined the project yet.",
            "➡️ Fay Wray is next on call for Payments, from ….",
        ]
    );
    assert_eq!(
        search,
        [
            "📞 Cat Stevens is now on call for Search until …, then Fay Wray.",
            "📞 Cat Stevens is now on call for Search until ….",
            "➡️ Fay Wray is next on call for Search, from ….",
        ]
    );
    let a_minute_later = tomorrow + Duration::minutes(1);
    assert_eq!(nights.looked_at(a_minute_later).await?, 0);
    assert_eq!(hand_over(w, a_minute_later).await?, NOBODY);
    Ok(())
}

/// Bob asks Eve, who has not joined yet, to cover for him from now on; then Dan, who is a member.
#[tokio::test]
async fn an_override_that_names_such_a_cover_during_a_shift_is_told_at_once() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
    let w = &nights.w;
    w.tell_schedule_changes(&w.workers());
    hand_over(w, Utc::now()).await?;

    let before = w.mail.sent().len();
    let by_eve = nights.covers(&["Payments"], [EVE, BOB], [-1, 60]).await?;
    assert_eq!(nights.told_since(before).await, still("bob", &["Payments"]));
    assert_eq!(hand_over(w, Utc::now()).await?, NOBODY);

    let before = w.mail.sent().len();
    for cover in by_eve {
        w.delete(OVERRIDE, cover).await?;
    }
    // Nothing changes for him.
    assert_eq!(nights.told_since(before).await, NOBODY);
    nights.covers(&["Payments"], [DAN, BOB], [-1, 60]).await?;
    assert_eq!(
        nights.told_since(before).await,
        in_place_of("Payments", "dan", "bob")
    );
    Ok(())
}

/// Eve was only invited, and covers for Bob on Payments, now and in his next shift. She joins.
#[tokio::test]
async fn whoever_joins_takes_over_the_shift_they_cover() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    hear_of_shifts(w, &[EVE]).await?;
    let teams = Teams::of(w)?;
    let invitation = teams.add(TEAM, EVE, false).await?;
    nights.covers(&["Payments"], [EVE, BOB], [-1, 60]).await?;
    assert_eq!(
        hand_over(w, Utc::now()).await?,
        news([(["bob"; 2], "now"), (["cat"; 2], "next")])
    );
    let both = ["Payments: Bob on Nights", "Search: Bob on Nights"];
    assert_eq!(on_call_time(w).await?, both);
    assert_eq!(on_call_for(w, BOB).await?, ["Payments", "Search"]);
    nights.channels.take();

    teams.accept(invitation).await?;
    assert_eq!(
        w.told_of_policies().await?,
        in_place_of("Payments", "eve", "bob")
    );
    let eve = ["Eve Curie"].map(str::to_string);
    assert_eq!(nights.on_call_in_channels(), [&eve[..], &[]]);
    let each = ["Payments: Eve on Nights", "Search: Bob on Nights"];
    assert_eq!(on_call_time(w).await?, each);
    assert_eq!(on_call_for(w, BOB).await?, ["Search"]);
    assert_eq!(hand_over(w, Utc::now()).await?, NOBODY);
    Ok(())
}

/// Cat's shift begins within a day, and Eve covers for her in Nights once she has joined.
#[tokio::test]
async fn the_reminder_of_a_shift_goes_to_whoever_is_paged_in_it() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    nights.remind(&[CAT, EVE]).await?;
    let teams = Teams::of(w)?;
    let invitation = teams.add(TEAM, EVE, false).await?;
    nights.covers(&[NIGHTS], [EVE, CAT], [12, 60]).await?;
    // Nights began an hour ago.
    nights.remind_at(Utc::now() - Duration::minutes(45)).await?;
    assert_eq!(
        nights.reminded().await,
        ["cat: On-call: Nights [Payments, Search]"]
    );

    teams.accept(invitation).await?;
    w.told_of_policies().await?;
    assert_eq!(
        nights.reminded().await,
        [
            "cat: Your on-call shift on Nights is now covered by Eve Curie []",
            "eve: Heads up: on-call: Nights [Payments, Search]",
        ]
    );
    Ok(())
}

/// Dan covers for Bob in Nights later today, and is taken out of the project before that. The
/// override that names him is still there, as one from an older server is.
#[tokio::test]
async fn whoever_is_away_stays_on_call_when_their_cover_has_left() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    nights.covers(&[NIGHTS], [DAN, BOB], [2, 4]).await?;
    hand_over(w, Utc::now()).await?;
    w.leave_project(DAN).await?;
    nights.channels.take();

    // Cat is next, where Dan was.
    let at = Utc::now() + Duration::hours(3);
    let next = news([(["cat"; 2], "next")]);
    assert_eq!(
        hand_over(w, at).await?,
        [still("bob", &["Payments", "Search"]), next].concat()
    );
    let letters = w.mail.read_by("bob");
    let why = "Dan Rather was to cover for you until ";
    let and_so = ", but isn&#x27;t a member of the project, so the pages still go to you.";
    let told_why = |letter: &&String| letter.contains(why) && letter.contains(and_so);
    assert_eq!(letters.iter().filter(told_why).count(), 2, "{letters:?}");
    assert_eq!(
        nights.lines()[0],
        [
            "📞 Bob Kahn is still on call for Payments until …. **Dan Rather** was to cover for Bob Kahn until …, but isn't a member of the project.",
            "➡️ Cat Stevens is next on call for Payments, from ….",
        ]
    );
    Ok(())
}

/// Bob has left as well: his shift is a gap, which the channels heard of as it began.
#[tokio::test]
async fn nobody_is_told_that_somebody_who_left_stays_on_call() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
    let w = &nights.w;
    nights.covers(&[NIGHTS], [EVE, BOB], [2, 4]).await?;
    w.leave_project(BOB).await?;
    hand_over(w, Utc::now()).await?;
    let [payments, _] = nights.lines();
    assert_eq!(
        payments,
        ["⚠️ Nobody is paged for Payments through schedule Nights until …, when Cat Stevens takes over: **Bob Kahn** is on call but isn't a member of the project."]
    );

    let at = Utc::now() + Duration::hours(3);
    assert_eq!(hand_over(w, at).await?, NOBODY);
    assert_eq!(nights.lines(), [SILENCE, SILENCE]);
    assert_eq!(nights.looked_at(at + Duration::minutes(1)).await?, 0);
    Ok(())
}

/// Nobody hears of a schedule that no policy in service pages, so the job looks at none for it.
#[tokio::test]
async fn a_schedule_that_pages_nobody_is_not_looked_at_for_a_cover_who_is_not_there() -> TestResult
{
    let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
    let w = &nights.w;
    let days = w.schedule("Days", &[BOB, CAT]).await?;
    let weekends = w.schedule("Weekends", &[BOB, CAT]).await?;
    let next = Level {
        next_in: &[weekends],
        minutes: 5,
        ..Level::default()
    };
    w.policy_of("Backup", &[next]).await?;
    for schedule in [days, weekends] {
        let until = Utc::now() + Duration::hours(20);
        w.away_in(schedule, BOB, Some(EVE), until).await?;
    }
    // Every schedule gets its first roster.
    assert_eq!(nights.looked_at(Utc::now()).await?, 3);
    assert_eq!(nights.looked_at(Utc::now()).await?, 0);
    Ok(())
}

/// Eve, who was only invited, covers for Bob on Payments, and Fay for all of the project.
#[tokio::test]
async fn a_wider_override_that_names_somebody_who_is_there_takes_the_shift() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
    let w = &nights.w;
    nights.covers(&["Payments"], [EVE, BOB], [-1, 20]).await?;
    nights.covers(&[], [FAY, BOB], [-1, 20]).await?;
    assert_eq!(
        hand_over(w, Utc::now()).await?,
        news([(["fay"; 2], "now"), (["bob"; 2], "next")])
    );
    let both = ["Payments: Fay on Nights", "Search: Fay on Nights"];
    assert_eq!(on_call_time(w).await?, both);

    let named = w.policy("Named", &[(&[BOB], 5)]).await?;
    nights.covers_on(named, [EVE, BOB]).await?;
    for policy in [nights.payments, named] {
        let record = w
            .open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        assert_eq!(w.wait_for_people(Kind::Incident, record, 1).await?, ["Fay"]);
        let level = nights.first_level(policy, Utc::now()).await?;
        assert_eq!(level, (vec![covering_for_bob(FAY)], Vec::new()));
    }
    Ok(())
}

/// Eve, who was only invited, covers for Bob on Payments, and nobody does anywhere else: there his
/// turns go to the next person. On Payments, where somebody was to cover for him, he is paged.
#[tokio::test]
async fn whoever_is_away_with_nobody_to_cover_elsewhere_stays_on_call_where_a_cover_is_named(
) -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
    let w = &nights.w;
    w.away(BOB, None, Utc::now() + Duration::hours(20)).await?;
    nights.covers(&["Payments"], [EVE, BOB], [-1, 20]).await?;
    hand_over(w, Utc::now()).await?;
    let each = ["Payments: Bob on Nights", "Search: Cat on Nights"];
    assert_eq!(on_call_time(w).await?, each);
    for (policy, person) in [(nights.payments, "Bob"), (nights.search, "Cat")] {
        let record = w
            .open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        assert_eq!(
            w.wait_for_people(Kind::Incident, record, 1).await?,
            [person]
        );
    }
    let stays = (
        vec![(BOB.to_string(), schedule_of("Nights"))],
        vec![NotPaged::NotProjectMember("Eve C.".to_string())],
    );
    let level = nights.first_level(nights.payments, Utc::now()).await?;
    assert_eq!(level, stays);
    Ok(())
}

/// Dan covers for Bob, on call in Nights and named by a rule and a team, until an instant: from
/// that instant on Bob is paged, and said to be.
#[tokio::test]
async fn who_is_told_reads_an_override_that_ends_now_as_paging_does() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    let backend = w.team("Backend", &[BOB]).await?;
    let ends_at = Utc::now() + Duration::hours(1);
    w.away(BOB, Some(DAN), ends_at).await?;
    let ends_at: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "endsAt" FROM "OnCallDutyPolicyUserOverride""#)
            .fetch_one(&w.pool)
            .await?;
    let level = Level {
        minutes: 5,
        ..Level::default()
    };
    let by_name = Level {
        people: &[BOB],
        ..level
    };
    let by_team = Level {
        teams: &[backend],
        ..level
    };
    let named = w.policy_of("Named", &[by_name]).await?;
    let in_team = w.policy_of("In a team", &[by_team]).await?;
    for (policy, through) in [
        (named, None),
        (in_team, Some(ReachedThrough::Team("Backend".to_string()))),
        (nights.payments, schedule_of("Nights")),
    ] {
        // A schedule hands over by the second.
        let before = nights
            .first_level(policy, ends_at - Duration::seconds(2))
            .await?;
        assert_eq!(before, (vec![covering_for_bob(DAN)], Vec::new()));
        let then = nights.first_level(policy, ends_at).await?;
        assert_eq!(then, (vec![(BOB.to_string(), through)], Vec::new()));
    }
    Ok(())
}

/// An override that names Eve, who was only invited, says who is paged until she joins, whether
/// her invitation has a name for her or not.
#[tokio::test]
async fn an_override_added_says_who_is_paged_until_its_cover_joins() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
    let w = &nights.w;
    w.tell_schedule_changes(&w.workers());
    hand_over(w, Utc::now()).await?;
    nights.channels.take();
    for (in_feed, covers, but) in [
        (
            "**Eve C.**",
            "Eve C.",
            ", but Eve C. hasn't joined the project yet",
        ),
        (
            "Whoever covers",
            "someone who hasn't joined the project yet",
            "",
        ),
    ] {
        for (on, policy) in [("Payments", "Payments"), (NIGHTS, "Payments (Nights)")] {
            let added = nights.covers(&[on], [EVE, BOB], [30, 40]).await?;
            notices_on_their_way::finish().await;
            let said: String = sqlx::query_scalar(
                r#"SELECT "feedInfoInMarkdown" FROM "OnCallDutyPolicyFeed"
                   WHERE "onCallDutyPolicyId" = $1 AND "feedInfoInMarkdown" LIKE '%Added a User Override%'
                   ORDER BY "createdAt" DESC LIMIT 1"#,
            )
            .bind(nights.payments)
            .fetch_one(&w.pool)
            .await?;
            let said = without_links(&said);
            let ends = format!(
                " {in_feed} hasn't joined the project yet, so **Bob Kahn** is still paged until they do."
            );
            assert!(said.ends_with(&ends), "{on}: {said}");
            let line = format!("🔁 Added an override on {policy}: {covers} covers for Bob Kahn from … to …{but}, so Bob Kahn is still paged until they do.");
            assert_eq!(nights.lines()[0], [line]);
            for cover in added {
                w.delete(OVERRIDE, cover).await?;
            }
            notices_on_their_way::finish().await;
            nights.channels.take();
        }
        let unnamed =
            format!(r#"UPDATE "TeamMember" SET "inviteeName" = NULL WHERE "userId" = '{EVE}'"#);
        run_sql(&w.pool, unnamed).await?;
    }
    Ok(())
}

/// Every reader of the overrides knows whose cover cannot be paged. Whoever has left since an
/// override ended did cover it.
#[tokio::test]
async fn an_override_is_read_with_whether_its_cover_is_a_member() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::with_eve_invited().await?);
    let w = &nights.w;
    for (cover, times) in [
        (EVE, [1, 2]),
        (EVE, [-2, -1]),
        (FAY, [3, 4]),
        (DAN, [5, 6]),
        (DAN, [-4, -3]),
    ] {
        nights.covers(&[], [cover, BOB], times).await?;
    }
    w.away(CAT, None, Utc::now() + Duration::hours(2)).await?;
    w.leave_project(DAN).await?;
    let read = w.store.list_overrides(&PROJECT.to_string()).await?;
    let mut read: Vec<(Option<String>, bool, bool)> = read
        .into_iter()
        .map(|it| {
            let record = it.record;
            let is_over = record.ends_at < Utc::now();
            let cover = record.route_alerts_to_user_id;
            (cover, is_over, record.cover_is_no_member)
        })
        .collect();
    read.sort();
    let of =
        |person: Uuid, is_over, is_no_member| (Some(person.to_string()), is_over, is_no_member);
    let mut expected = vec![
        (None, false, false),
        of(DAN, false, true),
        of(DAN, true, false),
        of(EVE, false, true),
        of(EVE, true, true),
        of(FAY, false, false),
    ];
    expected.sort();
    assert_eq!(read, expected);
    Ok(())
}

/// Whom a level pages and what brings the page to them, and why nobody else.
type PagedNow = (Vec<(String, Option<ReachedThrough>)>, Vec<NotPaged>);

fn schedule_of(name: &str) -> Option<ReachedThrough> {
    Some(ReachedThrough::Schedule(name.to_string()))
}

fn covering_for_bob(person: Uuid) -> (String, Option<ReachedThrough>) {
    let covering = ReachedThrough::CoveringFor("Bob Kahn".to_string());
    (person.to_string(), Some(covering))
}

impl Nights {
    /// Has `cover` take the pages of `away` from `policy` over for the day.
    async fn covers_on(&self, policy: Uuid, [cover, away]: [Uuid; 2]) -> TestResult {
        let until = Utc::now() + Duration::hours(20);
        self.w
            .away_from(Some(policy), away, Some(cover), until)
            .await
    }

    /// Whom the only level of `policy` is said to page at `now`.
    async fn first_level(&self, policy: Uuid, now: DateTime<Utc>) -> TestResult<PagedNow> {
        let rule: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
        )
        .bind(policy)
        .fetch_one(&self.w.pool)
        .await?;
        let state = self.w.state();
        let mut reader = LevelReader::new(&self.w.pool, &state, PROJECT, now);
        let level = reader.read_level(policy, rule, 1).await?;
        let targets = level.targets.into_iter();
        Ok((
            targets
                .map(|target| (target.user_id, target.reached_through))
                .collect(),
            level.not_paged,
        ))
    }
}

//! Whom a level of an on-call policy pages, whom it does not and why, and what brought each page
//! to its person (#16919, #17005): the lines of the run, the person's page, its notifications,
//! the email log and the record's feed all say the same.

use crate::on_call_world::{
    run_sql, without_links, Kind, Level, Line, OnCallWorld, Severity, TestResult, ADA, BOB, CAT,
    DAN, EVE, FAY, PROJECT, TEAM,
};
use chrono::{DateTime, Duration, Offset, TimeZone, Utc};
use ou_testkit::CapturedLog;
use ou_tz::Tz;
use serde_json::json;

const SENT: &str = "Alert Sent";
const NOT_A_MEMBER: &str = "Skipped because this user is not a member of the project.";
const NAMED_ALREADY: &str = "Skipped because notification sent to this user already.";
const ESCALATED: &str = "Skipped because they escalated this page.";
const NOBODY_AT_LEVEL: &str =
    "Nobody at this level could be paged, so the policy moved on at once.";
const NOBODY_ON_CALL: &str = "Skipped because no active users are found in this schedule.";
const NOBODY_NEXT: &str = "Skipped because nobody is next in this schedule's rotation: it has nobody else in it, or everybody else in it is away.";

fn text(text: &str) -> Option<String> {
    Some(text.to_string())
}

/// The line of level `level` of `policy` that pages `person`.
fn paged(policy: &str, level: u8, person: &str) -> Line {
    Line {
        policy: text(policy),
        level: Some(format!("Level {level}")),
        person: text(person),
        status: "Notification Sent".to_string(),
        message: SENT.to_string(),
        ..Line::default()
    }
}

/// The line of level `level` of `policy` that says why it does not page `person`, or anybody.
fn skipped(policy: &str, level: u8, person: Option<&str>, message: &str) -> Line {
    Line {
        policy: text(policy),
        level: Some(format!("Level {level}")),
        person: person.map(str::to_string),
        status: "Skipped".to_string(),
        message: message.to_string(),
        ..Line::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_is_away_is_paged_while_their_cover_has_not_joined_the_project() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    // Eve was invited, and has not answered yet.
    w.add_to_team(TEAM, EVE, false).await?;
    for person in [ADA, BOB, CAT, FAY] {
        w.away(person, Some(EVE), Utc::now() + Duration::days(1))
            .await?;
    }
    let night = w.team("Night", &[BOB]).await?;
    let rota = w.schedule("Rota", &[CAT]).await?;
    // Whoever is away is not next in a rotation, covered or not: Dan is, after Fay.
    let backup = w.schedule("Backup", &[ADA, FAY, DAN]).await?;
    let level = Level {
        minutes: 5,
        ..Level::default()
    };
    let policies = [
        w.policy_of(
            "1 person",
            &[Level {
                people: &[ADA],
                ..level
            }],
        )
        .await?,
        w.policy_of(
            "2 team",
            &[Level {
                teams: &[night],
                ..level
            }],
        )
        .await?,
        w.policy_of(
            "3 schedule",
            &[Level {
                schedules: &[rota],
                ..level
            }],
        )
        .await?,
        w.policy_of(
            "4 next",
            &[Level {
                next_in: &[backup],
                ..level
            }],
        )
        .await?,
    ];
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &policies).await?;
        let mut people = w.wait_for_people(kind, record, 4).await?;
        people.sort();
        assert_eq!(people, ["Ada", "Bob", "Cat", "Dan"], "{kind:?}");

        let mut lines = w.lines(kind, record).await?;
        // The runs go on side by side. The lines of each keep their order.
        lines.sort_by(|one, other| one.policy.cmp(&other.policy));
        let passed_over = |policy: &str, covering_for: &str| Line {
            covering_for: text(covering_for),
            ..skipped(policy, 1, Some("Eve"), NOT_A_MEMBER)
        };
        assert_eq!(
            lines,
            [
                passed_over("1 person", "Ada"),
                paged("1 person", 1, "Ada"),
                Line {
                    team: text("Night"),
                    ..passed_over("2 team", "Bob")
                },
                Line {
                    team: text("Night"),
                    ..paged("2 team", 1, "Bob")
                },
                Line {
                    schedule: text("Rota"),
                    ..passed_over("3 schedule", "Cat")
                },
                Line {
                    schedule: text("Rota"),
                    ..paged("3 schedule", 1, "Cat")
                },
                Line {
                    schedule: text("Backup"),
                    is_next: true,
                    ..paged("4 next", 1, "Dan")
                },
            ],
            "{kind:?}"
        );
        for run in w.runs(kind, record).await? {
            assert_eq!(run.status, "Executing", "{kind:?}: {run:?}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_is_passed_at_once_when_neither_who_it_names_nor_their_cover_is_a_member(
) -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.away(ADA, Some(EVE), Utc::now() + Duration::days(1))
        .await?;
    w.leave_project(ADA).await?;
    let policy = w.policy("Gone", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, ["Bob"], "{kind:?}");
        assert_eq!(
            w.lines(kind, record).await?,
            [
                Line {
                    covering_for: text("Ada"),
                    ..skipped("Gone", 1, Some("Eve"), NOT_A_MEMBER)
                },
                skipped("Gone", 1, None, NOBODY_AT_LEVEL),
                paged("Gone", 2, "Bob"),
            ],
            "{kind:?}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_is_away_is_paged_once_however_often_a_level_names_them() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.away(ADA, Some(EVE), Utc::now() + Duration::days(1))
        .await?;
    let night = w.team("Night", &[ADA]).await?;
    let policy = w
        .policy_of(
            "Twice",
            &[Level {
                people: &[ADA],
                teams: &[night],
                minutes: 5,
                ..Level::default()
            }],
        )
        .await?;
    let record = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    w.wait_for_people(Kind::Incident, record, 1).await?;
    w.settle().await;
    assert_eq!(w.mail.people(), ["ada"]);
    let passed_over = Line {
        covering_for: text("Ada"),
        ..skipped("Twice", 1, Some("Eve"), NOT_A_MEMBER)
    };
    assert_eq!(
        w.lines(Kind::Incident, record).await?,
        [
            Line {
                team: text("Night"),
                ..passed_over.clone()
            },
            Line {
                team: text("Night"),
                ..paged("Twice", 1, "Ada")
            },
            passed_over,
            skipped("Twice", 1, Some("Ada"), NAMED_ALREADY),
        ]
    );
    Ok(())
}

/// Dan covers for Cat on Secondary alone, and she is away from Reserve (#16273). Whatever else
/// names her pages her: a level, a team, the schedule Primary. Her turn on Secondary is Dan's for
/// every policy that pages it, one made afterwards too, and she is not next in Reserve.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cover_on_one_schedule_takes_the_pages_of_that_schedule_alone() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let night = [w.team("Night", &[CAT]).await?];
    let primary = [w.schedule("Primary", &[CAT]).await?];
    let secondary = [w.schedule("Secondary", &[CAT, FAY]).await?];
    let reserve = [w.schedule("Reserve", &[FAY, CAT, BOB]).await?];
    let until = Utc::now() + Duration::days(3);
    w.away_in(secondary[0], CAT, Some(DAN), until).await?;
    w.away_in(reserve[0], CAT, None, until).await?;

    let level = Level {
        minutes: 5,
        ..Level::default()
    };
    let covered = |policy: &str| Line {
        schedule: text("Secondary"),
        covering_for: text("Cat"),
        ..paged(policy, 1, "Dan")
    };
    let of_the_team = Line {
        team: text("Night"),
        ..paged("Of her team", 1, "Cat")
    };
    let on_primary = Line {
        schedule: text("Primary"),
        ..paged("On Primary", 1, "Cat")
    };
    let next = Line {
        schedule: text("Reserve"),
        is_next: true,
        ..paged("Next in Reserve", 1, "Bob")
    };
    let cases = [
        (
            "Herself",
            Level {
                people: &[CAT],
                ..level
            },
            vec![paged("Herself", 1, "Cat")],
        ),
        (
            "Of her team",
            Level {
                teams: &night,
                ..level
            },
            vec![of_the_team],
        ),
        (
            "On Primary",
            Level {
                schedules: &primary,
                ..level
            },
            vec![on_primary],
        ),
        (
            "On Secondary",
            Level {
                schedules: &secondary,
                ..level
            },
            vec![covered("On Secondary")],
        ),
        (
            "Next in Reserve",
            Level {
                next_in: &reserve,
                ..level
            },
            vec![next],
        ),
        (
            "Both",
            Level {
                people: &[CAT],
                schedules: &secondary,
                ..level
            },
            vec![paged("Both", 1, "Cat"), covered("Both")],
        ),
    ];
    for (name, level, mut expected) in cases {
        let policy = w.policy_of(name, &[level]).await?;
        for kind in [Kind::Incident, Kind::Alert] {
            let record = w.open(kind, Severity::Critical, &[policy]).await?;
            w.wait_for_people(kind, record, expected.len()).await?;
            w.settle().await;
            let mut lines = w.lines(kind, record).await?;
            lines.sort();
            expected.sort();
            assert_eq!(lines, expected, "{name}: {kind:?}");
        }
    }
    Ok(())
}

/// One level with every reason not to page somebody, and every way to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_says_of_each_target_whom_it_paged_or_why_nobody() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.add_to_team(TEAM, EVE, false).await?;
    let until = Utc::now() + Duration::hours(20);
    w.away(ADA, None, until).await?;
    w.away(BOB, Some(CAT), until).await?;
    let night = w.team("Night", &[BOB, DAN]).await?;
    let nobody = w.team("Nobody", &[]).await?;
    let gap = w.schedule("Gap", &[]).await?;
    let rota = w.schedule("Rota", &[FAY, DAN]).await?;
    let alone = w.schedule("Alone", &[FAY]).await?;
    let policy = w
        .policy_of(
            "All",
            &[
                Level {
                    people: &[ADA, BOB, EVE, CAT],
                    teams: &[night, nobody],
                    schedules: &[gap, rota],
                    next_in: &[rota, alone],
                    minutes: 5,
                },
                Level {
                    people: &[BOB],
                    ..Level::default()
                },
            ],
        )
        .await?;
    let away = format!(
        "Skipped because this user is away until {}, and nobody is named to cover for them.",
        until.format("%Y-%m-%d %H:%M UTC")
    );
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        let mut people = w.wait_for_people(kind, record, 3).await?;
        w.settle().await;
        people.sort();
        assert_eq!(people, ["Cat", "Dan", "Fay"], "{kind:?}");

        let mut expected = [
            Line {
                team: text("Night"),
                covering_for: text("Bob"),
                ..paged("All", 1, "Cat")
            },
            Line {
                team: text("Night"),
                ..paged("All", 1, "Dan")
            },
            Line {
                team: text("Nobody"),
                ..skipped("All", 1, None, "Skipped because this team has no members.")
            },
            skipped("All", 1, Some("Ada"), &away),
            // Bob again, whom Cat covers, and Cat herself.
            skipped("All", 1, Some("Cat"), NAMED_ALREADY),
            skipped("All", 1, Some("Cat"), NAMED_ALREADY),
            skipped("All", 1, Some("Eve"), NOT_A_MEMBER),
            Line {
                schedule: text("Gap"),
                ..skipped("All", 1, None, NOBODY_ON_CALL)
            },
            Line {
                schedule: text("Rota"),
                ..paged("All", 1, "Fay")
            },
            Line {
                schedule: text("Rota"),
                is_next: true,
                ..skipped("All", 1, Some("Dan"), NAMED_ALREADY)
            },
            Line {
                schedule: text("Alone"),
                is_next: true,
                ..skipped("All", 1, None, NOBODY_NEXT)
            },
        ];
        let mut lines = w.lines(kind, record).await?;
        lines.sort();
        expected.sort();
        assert_eq!(lines, expected, "{kind:?}");

        let mut feed: Vec<String> = w
            .feed(kind, record)
            .await?
            .iter()
            .map(|entry| without_links(entry))
            .filter(|entry| entry.contains("**Level 1 of 2**"))
            .collect();
        feed.sort();
        let away = format!(
            "On-call policy **All** did not page **Ada Lovelace** at **Level 1 of 2**.\n\nAway until `{}`, and nobody is named to cover for them.",
            until.format("%Y-%m-%dT%H:%M:00.000Z")
        );
        let mut said = [
            "On-call policy **All** is paging **Cat Stevens** via email at **Level 1 of 2**, as a member of **Night**.\n\nThey are covering for Bob Kahn (a user override).",
            "On-call policy **All** is paging **Dan Rather** via email at **Level 1 of 2**, as a member of **Night**.",
            "On-call policy **All** paged nobody at **Level 1 of 2**: team **Nobody** has no members.",
            &away,
            "On-call policy **All** did not page **Cat Stevens** at **Level 1 of 2**.\n\nSkipped because notification sent to this user already.",
            "On-call policy **All** did not page **Cat Stevens** at **Level 1 of 2**.\n\nSkipped because notification sent to this user already.",
            "On-call policy **All** did not page **someone who hasn't joined the project yet** at **Level 1 of 2**.\n\nSkipped because this user is not a member of the project.",
            "On-call policy **All** paged nobody at **Level 1 of 2**: nobody was on call in schedule **Gap**.\n\nSkipped because no active users are found in this schedule.",
            "On-call policy **All** is paging **Fay Wray** via email at **Level 1 of 2** (schedule **Rota**).",
            "On-call policy **All** did not page **Dan Rather** at **Level 1 of 2** (next in the **Rota** rotation).\n\nSkipped because notification sent to this user already.",
            "On-call policy **All** paged nobody at **Level 1 of 2**: nobody was next in the **Alone** rotation.\n\nSkipped because nobody is next in this schedule's rotation: it has nobody else in it, or everybody else in it is away.",
        ];
        said.sort_unstable();
        assert_eq!(feed, said, "{kind:?}");
    }
    Ok(())
}

/// The team, the schedule and the cover that brought a page to its person, as each row of the
/// page keeps them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_and_its_notifications_say_what_brought_it_to_the_person() -> TestResult {
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.away(BOB, Some(CAT), Utc::now() + Duration::hours(20))
        .await?;
    let night = w.team("Night", &[BOB]).await?;
    let rota = w.schedule("Rota", &[FAY, DAN]).await?;
    let policy = w
        .policy_of(
            "Ways",
            &[Level {
                people: &[ADA],
                teams: &[night],
                schedules: &[rota],
                next_in: &[rota],
                minutes: 5,
            }],
        )
        .await?;
    let record = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    w.wait_for_people(Kind::Incident, record, 4).await?;
    w.settle().await;

    let row = |person: &str, team: Option<&str>, schedule: Option<&str>, covered: Option<&str>| {
        [Some(person), team, schedule, covered].map(|name| name.map(str::to_string))
    };
    let read = async |sql: &'static str| -> TestResult<Vec<[Option<String>; 4]>> {
        let rows: Vec<Row> = sqlx::query_as(sql).fetch_all(&w.pool).await?;
        Ok(rows
            .into_iter()
            .map(|(person, team, schedule, covered)| [person, team, schedule, covered])
            .collect())
    };

    let pages = read(
        r#"SELECT split_part(person."name", ' ', 1), team."name", schedule."name",
                  split_part(covered."name", ' ', 1)
           FROM "UserOnCallLog" page
           JOIN "User" person ON person."_id" = page."userId"
           LEFT JOIN "Team" team ON team."_id" = page."userBelongsToTeamId"
           LEFT JOIN "OnCallDutyPolicySchedule" schedule ON schedule."_id" = page."onCallDutyScheduleId"
           LEFT JOIN "User" covered ON covered."_id" = page."overridedByUserId"
           ORDER BY 1"#,
    )
    .await?;
    assert_eq!(
        pages,
        [
            row("Ada", None, None, None),
            row("Cat", Some("Night"), None, Some("Bob")),
            row("Dan", None, Some("Rota"), None),
            row("Fay", None, Some("Rota"), None),
        ]
    );

    // A notification keeps the team, and the line of the run that paged the person.
    let notifications = read(
        r#"SELECT split_part(person."name", ' ', 1), team."name", schedule."name",
                  split_part(covered."name", ' ', 1)
           FROM "UserOnCallLogTimeline" sent
           JOIN "User" person ON person."_id" = sent."userId"
           JOIN "OnCallDutyPolicyExecutionLogTimeline" line
             ON line."_id" = sent."onCallDutyPolicyExecutionLogTimelineId"
             AND line."alertSentToUserId" = sent."userId" AND line."status" = 'Notification Sent'
           LEFT JOIN "Team" team ON team."_id" = sent."userBelongsToTeamId"
           LEFT JOIN "OnCallDutyPolicySchedule" schedule ON schedule."_id" = line."onCallDutyScheduleId"
           LEFT JOIN "User" covered ON covered."_id" = line."overridedByUserId"
           ORDER BY 1"#,
    )
    .await?;
    assert_eq!(notifications, pages);

    let emails = read(
        r#"SELECT split_part(person."name", ' ', 1), team."name", schedule."name", NULL::text
           FROM "EmailLog" mail
           JOIN "User" person ON person."_id" = mail."userId"
           LEFT JOIN "Team" team ON team."_id" = mail."teamId"
           LEFT JOIN "OnCallDutyPolicySchedule" schedule ON schedule."_id" = mail."onCallDutyPolicyScheduleId"
           ORDER BY 1"#,
    )
    .await?;
    assert_eq!(
        emails,
        [
            row("Ada", None, None, None),
            row("Cat", Some("Night"), None, None),
            row("Dan", None, Some("Rota"), None),
            row("Fay", None, Some("Rota"), None),
        ]
    );
    Ok(())
}

/// Ada escalates the page. A later level that names her too says that she did, and one that
/// names nobody else is passed with nothing more to say.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_level_says_that_somebody_it_names_escalated_the_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Ladder", &[(&[ADA], 5), (&[ADA], 5), (&[ADA, BOB], 5)])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let run = w.runs(kind, record).await?.remove(0).id;
        let outcome = w
            .engine()
            .pass_on_execution(&run.to_string(), &ADA.to_string(), None)
            .await?;
        assert!(outcome.passed_on, "{kind:?}: {outcome:?}");
        w.settle().await;

        let mut later = w.lines(kind, record).await?;
        later.retain(|line| line.level.as_deref() != Some("Level 1"));
        later.sort();
        assert_eq!(
            later,
            [
                skipped("Ladder", 2, Some("Ada"), ESCALATED),
                skipped("Ladder", 3, Some("Ada"), ESCALATED),
                paged("Ladder", 3, "Bob"),
            ],
            "{kind:?}"
        );
    }
    Ok(())
}

/// Why a run paged nobody (#20918). Its levels had nobody to page, which the policy's owners put
/// right. Or they had somebody, and nothing reached them: what is to be done is in their own lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_paged_nobody_says_whether_it_had_somebody_to_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    // Each policy that pages somebody with nothing verified names its own person so concurrent
    // runs on the same record do not merge into one another's still-starting page.
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" IN ('{BOB}', '{DAN}', '{FAY}')"#
        ),
    )
    .await?;
    w.away(CAT, None, Utc::now() + Duration::days(1)).await?;
    w.add_to_team(TEAM, EVE, false).await?;
    let nobody_in = w.team("Nobody", &[]).await?;
    let gap = w.schedule("Gap", &[]).await?;
    let nobody = Level {
        minutes: 5,
        ..Level::default()
    };
    let person = |people| Level { people, ..nobody };
    let empty_team = Level {
        teams: &[nobody_in],
        ..nobody
    };
    let nobody_on_call = Level {
        schedules: &[gap],
        next_in: &[gap],
        ..nobody
    };
    let had_nobody = (
        "Execution completed, but no one was notified: no escalation rule of this policy had anybody to page. This policy's owners should add responders to its escalation rules, or check who is on call in its schedules.",
        "This policy's owners should add responders to its escalation rules, or check who is on call in its schedules.",
    );
    let reached_nobody = (
        "Execution completed, but no one was notified: nobody this policy pages could be reached. Each person's line says why.",
        "Nobody it pages could be reached. Each person's own entry says why.",
    );
    let cases: [(&str, &[Level<'_>], (&str, &str)); 8] = [
        ("1 no responders", &[nobody, nobody], had_nobody),
        ("2 empty team", &[empty_team], had_nobody),
        ("3 nobody on call", &[nobody_on_call], had_nobody),
        ("4 nothing verified", &[person(&[BOB])], reached_nobody),
        ("5 away", &[person(&[CAT])], reached_nobody),
        ("6 not joined", &[person(&[EVE])], reached_nobody),
        ("7 all of them", &[person(&[DAN, CAT, EVE])], reached_nobody),
        (
            "8 both",
            &[nobody, person(&[FAY]), nobody_on_call],
            reached_nobody,
        ),
    ];
    let mut policies = Vec::new();
    for (name, levels, _) in cases {
        policies.push(w.policy_of(name, levels).await?);
    }
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &policies).await?;
        w.levels_paged().await?;
        w.settle().await;
        let mut runs = w.runs(kind, record).await?;
        runs.sort_by(|one, other| one.policy.cmp(&other.policy));
        let ended: Vec<_> = runs
            .iter()
            .map(|run| {
                (
                    run.policy.as_str(),
                    run.status.as_str(),
                    run.message.as_str(),
                )
            })
            .collect();
        let status = "Execution Completed - No One Notified";
        assert_eq!(
            ended,
            cases.map(|(policy, _, (why, _))| (policy, status, why)),
            "{kind:?}"
        );
        let mut feed: Vec<String> = w
            .feed(kind, record)
            .await?
            .iter()
            .map(|entry| without_links(entry))
            .filter(|entry| entry.contains(" went through "))
            .collect();
        feed.sort();
        assert_eq!(
            feed,
            cases.map(|(policy, _, (_, why))| format!(
                "On-call policy **{policy}** went through every escalation rule and paged nobody.\n\n{why}"
            )),
            "{kind:?}"
        );
    }
    Ok(())
}

/// An hour a day is worked on New York's clock, set in the other half of the year. Read on UTC's
/// clock it would be an hour off, and nobody would be on duty now.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_pages_whoever_is_on_duty_however_its_time_zone_is_spelled() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let now = Utc::now();
    let new_york: Tz = "America/New_York".parse()?;
    let offset_at = |at: DateTime<Utc>| {
        let offset = new_york.offset_from_utc_datetime(&at.naive_utc()).fix();
        Duration::seconds(i64::from(offset.local_minus_utc()))
    };
    let set_on = (1..=12)
        .map(|months| now - Duration::days(30 * months))
        .find(|day| offset_at(*day) != offset_at(now))
        .ok_or("New York's clocks are not changed any more")?;
    let same_time_in_new_york = set_on + offset_at(now) - offset_at(set_on);
    for (zone, middle) in [
        ("America/New_York", same_time_in_new_york),
        ("america/new_york", same_time_in_new_york),
        ("America_New_York", same_time_in_new_york),
        ("utc", set_on),
        // No zone: UTC's clock.
        ("Nope/Zone", set_on),
    ] {
        let schedule = w.schedule(zone, &[ADA]).await?;
        let hours = json!({"_type": "RestrictionTimes", "value": {
            "restictionType": "Daily",
            "dayRestrictionTimes": {
                "startTime": middle - Duration::minutes(30),
                "endTime": middle + Duration::minutes(30),
            },
            "weeklyRestrictionTimes": [],
        }});
        sqlx::query(r#"UPDATE "OnCallDutyPolicySchedule" SET "timezone" = $2 WHERE "_id" = $1"#)
            .bind(schedule)
            .bind(zone)
            .execute(&w.pool)
            .await?;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "restrictionTimes" = $2
               WHERE "onCallDutyPolicyScheduleId" = $1"#,
        )
        .bind(schedule)
        .bind(hours)
        .execute(&w.pool)
        .await?;
        let level = Level {
            schedules: &[schedule],
            ..Level::default()
        };
        let policy = w.policy_of(zone, &[level]).await?;
        let incident = w
            .open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        w.settle().await;
        let paged = w.people_notified(Kind::Incident, incident).await?;
        assert_eq!(paged, ["Ada"], "{zone}");
    }
    Ok(())
}

/// One nobody knows is refused by name, for a new schedule and for a change; one in another case
/// is saved as it was sent. A schedule that has had such a zone since before can still be changed
/// in all else. It is read in UTC, and the log says so, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_takes_only_a_time_zone_there_is() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let table = "OnCallDutyPolicySchedule";
    let new =
        |name: &str, zone: &str| json!({"projectId": PROJECT, "name": name, "timezone": zone});
    let schedule = w.create_row(table, new("Days", "europe/paris")).await?;
    let stored = || {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "timezone" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(schedule)
        .fetch_one(&w.pool)
    };
    assert_eq!(stored().await?.as_deref(), Some("europe/paris"));
    w.change(table, schedule, json!({"timezone": "ASIA/TOKYO"}))
        .await?;
    assert_eq!(stored().await?.as_deref(), Some("ASIA/TOKYO"));

    let refusal = "\"Nope/Zone\" is not a time zone. Use an IANA time zone, such as Europe/London or America/New_York.";
    let created = w.create_row(table, new("Nights", "Nope/Zone")).await;
    assert_eq!(
        created.map_err(|error| error.to_string()),
        Err(refusal.to_string())
    );
    let changed = w
        .change(table, schedule, json!({"timezone": "Nope/Zone"}))
        .await;
    assert_eq!(
        changed.map_err(|error| error.to_string()),
        Err(refusal.to_string())
    );
    assert_eq!(stored().await?.as_deref(), Some("ASIA/TOKYO"));

    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule" SET "timezone" = 'Nope/Zone' WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .execute(&w.pool)
    .await?;
    let every_field = json!({"name": "Weekdays", "timezone": "Nope/Zone"});
    w.change(table, schedule, every_field).await?;
    let another = w
        .change(table, schedule, json!({"timezone": "Mars/Base"}))
        .await;
    assert!(another.is_err());
    assert_eq!(stored().await?.as_deref(), Some("Nope/Zone"));

    let log = CapturedLog::default();
    let listening = log.listen();
    for _ in 0..2 {
        let read = w.store.get_schedule(&schedule.to_string()).await?;
        assert!(read.is_some());
    }
    drop(listening);
    let said: Vec<String> = log
        .lines()
        .into_iter()
        .filter(|line| line.contains("Nope/Zone"))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&schedule.to_string()), "{said:?}");
    Ok(())
}

//! Pages that none of their person's notification rules is for (#17006), or can send as each goes
//! through a channel that is switched off (#18293): they go to the methods the person verified, or
//! nowhere. The run's line, the person's page and the record's feed say which, and why; the
//! policy's owners and the person are told by email, once in a day of each of the two (#18277),
//! and by what each channel answered (#20887).

use crate::on_call_world::{
    run_sql, without_links, Kind, OnCallWorld, Refusal, Severity, TestResult, ADA, BOB, CAT, DAN,
    EVE, FAY, PROJECT,
};
use crate::two_at_once_pg::wait_until;
use axum::http::{Method, StatusCode};
use ou_domain_incidents::on_their_way;
use ou_notifications::email::EmailError;
use serde_json::json;
use uuid::Uuid;

const NO_RULES: &str = "No notification rules found for this user. User should add the rules in User Settings > How to Reach Me.";
const BOB_HAS_NO_METHOD: &str = "Bob Kahn has no verified notification method, so this page could not be delivered. Ask them to add one in User Settings > Notification Methods.";
const BY_THE_FALLBACK: &str =
    "No notification rule configured for Critical; notified via fallback (Email).";

/// The subjects of the emails: to an owner and to the person, of a page that was sent on and of
/// one that reached nobody.
const USED: &str = "On-call fallback used in Acme";
const NO_RULE: &str = "You were paged in Acme without a notification rule";
const NOBODY: &str = "A page in Acme reached nobody";
const NOT_REACHED: &str = "A page in Acme could not reach you";

/// Ada has rules for every page. Bob has none and verified no method; Cat has rules for records
/// of the low severity only; Dan has none, and an address he verified; Fay chose not to be paged
/// about critical records.
async fn world() -> TestResult<Option<OnCallWorld>> {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(None);
    };
    let critical = format!(
        r#"("incidentSeverityId" = '{}' OR "alertSeverityId" = '{}')"#,
        Kind::Incident.severity(Severity::Critical),
        Kind::Alert.severity(Severity::Critical)
    );
    run_sql(
        &w.pool,
        format!(
            r#"DELETE FROM "UserNotificationRule" WHERE "userId" IN ('{BOB}', '{DAN}');
               DELETE FROM "UserNotificationRule" WHERE "userId" = '{CAT}' AND {critical};
               UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" = '{BOB}';
               UPDATE "UserNotificationRule" SET "isOptOut" = true, "userEmailId" = NULL
               WHERE "userId" = '{FAY}' AND {critical};"#
        ),
    )
    .await?;
    Ok(Some(w))
}

/// Has the project fall back on the methods people verified, or not.
async fn set_fallback(w: &OnCallWorld, is_on: bool) -> TestResult {
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = {} WHERE "_id" = '{PROJECT}'"#,
            !is_on
        ),
    )
    .await
}

/// Opens a critical record that names `policy`, and waits until all of its pages and of the
/// emails about them went out.
async fn open(w: &OnCallWorld, kind: Kind, policy: Uuid) -> TestResult<Uuid> {
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    w.levels_paged().await?;
    w.settle().await;
    Ok(record)
}

/// What a record's kind is called in the middle of a sentence.
const fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Incident => "incident",
        Kind::Alert => "alert",
        Kind::IncidentEpisode => "incident episode",
        Kind::AlertEpisode => "alert episode",
    }
}

/// Whom each line of the record's runs names, where it stands and what it says. What a line says
/// of a whole level names nobody, and is left out.
async fn lines(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<[String; 3]>> {
    let mut lines: Vec<_> = w
        .lines(kind, record)
        .await?
        .into_iter()
        .filter_map(|line| Some([line.person?, line.status, line.message]))
        .collect();
    lines.sort();
    Ok(lines)
}

/// Whom each page about the record is for, where it stands and what it says.
async fn pages(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<[String; 3]>> {
    let mut pages: Vec<_> = w
        .pages(kind, record)
        .await?
        .into_iter()
        .map(|page| [page.person, page.status, page.message])
        .collect();
    pages.sort();
    Ok(pages)
}

fn say<const N: usize>(rows: [[&str; 3]; N]) -> [[String; 3]; N] {
    rows.map(|row| row.map(str::to_string))
}

/// The emails that tell of missing rules, whom each went to and its subject, since the first
/// `after` emails. Pages go to other addresses.
fn told(w: &OnCallWorld, after: usize) -> Vec<(String, String)> {
    let mut told: Vec<_> = w
        .mail
        .letters()
        .into_iter()
        .skip(after)
        .filter_map(|mail| {
            let person = mail.to.strip_suffix("@example.com")?.to_string();
            Some((person, mail.subject))
        })
        .collect();
    told.sort();
    told
}

fn emails<const N: usize>(rows: [(&str, &str); N]) -> [(String, String); N] {
    rows.map(|(person, subject)| (person.to_string(), subject.to_string()))
}

/// Makes `people` owners of `policy`.
async fn own(w: &OnCallWorld, policy: Uuid, people: &[Uuid]) -> TestResult {
    for person in people {
        run_sql(
            &w.pool,
            format!(
                r#"INSERT INTO "OnCallDutyPolicyOwnerUser" ("version", "projectId", "onCallDutyPolicyId", "userId")
                   VALUES (1, '{PROJECT}', '{policy}', '{person}')"#
            ),
        )
        .await?;
    }
    Ok(())
}

/// The emails of ten critical records that name `policy`, opened one after the other.
async fn told_of_ten(
    w: &OnCallWorld,
    kind: Kind,
    policy: Uuid,
) -> TestResult<Vec<(String, String)>> {
    let before = w.mail.letters().len();
    for _ in 0..10 {
        w.open(kind, Severity::Critical, &[policy]).await?;
    }
    w.levels_paged().await?;
    w.settle().await;
    Ok(told(w, before))
}

/// Has Dan's one method be verified, or not.
async fn verify_dan(w: &OnCallWorld, is_verified: bool) -> TestResult {
    run_sql(
        &w.pool,
        format!(r#"UPDATE "UserEmail" SET "isVerified" = {is_verified} WHERE "userId" = '{DAN}'"#),
    )
    .await
}

/// Has Dan paged at an address that gets nothing else.
async fn give_dan_a_pager(w: &OnCallWorld) -> TestResult {
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "UserEmail" SET "email" = 'pager@oncall.example.com' WHERE "userId" = '{DAN}'"#
        ),
    )
    .await
}

/// The mail server knows nobody at this address.
fn knows_nobody() -> EmailError {
    let message = "550 5.1.1 <pager> is unknown".to_string();
    EmailError::Smtp {
        response_code: Some(550),
        response: message.clone(),
        message,
        refused_inline_images: false,
    }
}

fn is_away() -> EmailError {
    EmailError::Transport("The mail server did not answer.".to_string())
}

/// The mail server was given the whole email, and the connection broke before it answered.
fn is_silent() -> EmailError {
    EmailError::Unanswered("The connection broke.".to_string())
}

/// What the last email to `person` with this subject says.
fn last_letter(w: &OnCallWorld, person: &str, subject: &str) -> String {
    let address = format!("{person}@example.com");
    let letters = w.mail.letters().into_iter().rev();
    letters
        .filter(|mail| mail.to == address && mail.subject == subject)
        .map(|mail| mail.html)
        .next()
        .unwrap_or_default()
}

/// The line that paged somebody, their page and the feed say the same of each: that they were
/// reached without a rule and how, that they could not be, or that they chose not to be.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_without_a_rule_says_where_it_went_or_why_nowhere() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w
        .policy("Payments", &[(&[ADA, BOB, CAT, DAN, FAY], 30)])
        .await?;
    for kind in Kind::ALL {
        let noun = noun(kind);
        let opted_out = format!("You have opted out of notifications for Critical {noun}s.");

        let record = open(&w, kind, policy).await?;
        let mut notified = w.people_notified(kind, record).await?;
        notified.sort();
        assert_eq!(notified, ["Ada", "Cat", "Dan"], "{noun}");
        assert_eq!(
            lines(&w, kind, record).await?,
            say([
                ["Ada", "Notification Sent", "Alert Sent"],
                ["Bob", "Error", BOB_HAS_NO_METHOD],
                ["Cat", "Notification Sent", BY_THE_FALLBACK],
                ["Dan", "Notification Sent", BY_THE_FALLBACK],
                ["Fay", "Skipped", &opted_out],
            ]),
            "{noun}"
        );
        let of_pages = pages(&w, kind, record).await?;
        let [ada, others @ ..] = of_pages.as_slice() else {
            return Err("no page".into());
        };
        assert_eq!(ada[..2], ["Ada", "Completed"], "{noun}");
        assert_eq!(
            others,
            say([
                ["Bob", "Error", BOB_HAS_NO_METHOD],
                ["Cat", "Completed", BY_THE_FALLBACK],
                ["Dan", "Completed", BY_THE_FALLBACK],
                ["Fay", "Completed", &opted_out],
            ]),
            "{noun}"
        );
        let feed = w.feed(kind, record).await?;
        let feed: Vec<_> = feed.iter().map(|entry| without_links(entry)).collect();
        for entry in [
            format!("On-call policy **Payments** could not page **Bob Kahn** at **Level 1 of 1**.\n\n{BOB_HAS_NO_METHOD}"),
            format!("On-call policy **Payments** is paging **Cat Stevens** via email at **Level 1 of 1**.\n\n{BY_THE_FALLBACK}"),
            format!("On-call policy **Payments** is paging **Dan Rather** via email at **Level 1 of 1**.\n\n{BY_THE_FALLBACK}"),
            format!("On-call policy **Payments** did not page **Fay Wray** at **Level 1 of 1**.\n\n{opted_out}"),
        ] {
            let times = feed.iter().filter(|said| **said == entry).count();
            assert_eq!(times, 1, "{noun}: {entry}\n{feed:#?}");
        }

        // Without the fallback, only their own rules page people.
        set_fallback(&w, false).await?;
        let record = open(&w, kind, policy).await?;
        set_fallback(&w, true).await?;
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{noun}");
        let expected = say([
            ["Bob", "Error", NO_RULES],
            ["Cat", "Error", NO_RULES],
            ["Dan", "Error", NO_RULES],
        ]);
        assert_eq!(lines(&w, kind, record).await?[1..4], expected, "{noun}");
        assert_eq!(pages(&w, kind, record).await?[1..4], expected, "{noun}");
        let feed = w.feed(kind, record).await?.join("\n");
        assert!(
            without_links(&feed).contains(&format!(
                "could not page **Dan Rather** at **Level 1 of 1**.\n\n{NO_RULES}"
            )),
            "{noun}: {feed}"
        );
    }
    Ok(())
}

/// The job that goes on with a page whose start was cut off writes the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_the_job_starts_says_the_same() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[BOB, DAN, FAY], 30)]).await?;
    let opted_out = "You have opted out of notifications for Critical incidents.";
    for (is_on, of_bob, of_dan) in [
        (true, BOB_HAS_NO_METHOD, BY_THE_FALLBACK),
        (false, NO_RULES, NO_RULES),
    ] {
        set_fallback(&w, is_on).await?;
        let record = open(&w, Kind::Incident, policy).await?;
        run_sql(
            &w.pool,
            format!(
                r#"UPDATE "UserOnCallLog" SET "status" = 'Executing', "statusMessage" = 'cut off',
                          "executedNotificationRules" = NULL
                   WHERE "triggeredByIncidentId" = '{record}';
                   UPDATE "OnCallDutyPolicyExecutionLogTimeline"
                   SET "status" = 'Executing', "statusMessage" = 'cut off'
                   WHERE "triggeredByIncidentId" = '{record}';"#
            ),
        )
        .await?;
        w.person_page_job(1).await?;
        let of_dans_line = if is_on { "Notification Sent" } else { "Error" };
        let of_dans_page = if is_on { "Completed" } else { "Error" };
        assert_eq!(
            lines(&w, Kind::Incident, record).await?,
            say([
                ["Bob", "Error", of_bob],
                ["Dan", of_dans_line, of_dan],
                ["Fay", "Skipped", opted_out],
            ])
        );
        assert_eq!(
            pages(&w, Kind::Incident, record).await?,
            say([
                ["Bob", "Error", of_bob],
                ["Dan", of_dans_page, of_dan],
                ["Fay", "Completed", opted_out],
            ])
        );
    }
    Ok(())
}

/// A level that reaches nobody, because each of its people opted out or has no way to be
/// reached, is passed at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_of_people_who_cannot_be_reached_is_passed_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w
        .policy("Payments", &[(&[FAY, BOB], 30), (&[ADA], 30)])
        .await?;
    let record = open(&w, Kind::Incident, policy).await?;
    assert_eq!(w.people_notified(Kind::Incident, record).await?, ["Ada"]);
    Ok(())
}

/// Somebody who opted out and has a rule for the same page all the same gets it: a page is not
/// lost over settings that contradict each other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_beside_an_opt_out_pages() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.notify(FAY, 0).await?;
    let policy = w.policy("Payments", &[(&[FAY], 30)]).await?;
    for kind in Kind::ALL {
        let record = open(&w, kind, policy).await?;
        assert_eq!(w.people_notified(kind, record).await?, ["Fay"], "{kind:?}");
        assert_eq!(
            lines(&w, kind, record).await?,
            say([["Fay", "Notification Sent", "Alert Sent"]]),
            "{kind:?}"
        );
    }
    Ok(())
}

/// The owners of the policy are told of each person once in a day for each kind of record, and
/// so is the person; nobody of a person who opted out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owners_and_the_person_are_told_once_of_a_page_without_a_rule() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // Whoever may do everything in the project owns it.
    let leads = w.team("Leads", &[ADA]).await?;
    // Of the owners of a policy, Eve is no member and Fay has not joined their team.
    let night = w.team("Night", &[CAT]).await?;
    w.add_to_team(night, FAY, false).await?;
    let owned = w
        .policy("Pay & <b>Go</b>", &[(&[BOB, DAN, FAY], 30)])
        .await?;
    let nobodys = w.policy("Nobody's", &[(&[BOB, DAN, FAY], 30)]).await?;
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission")
               VALUES (1, '{PROJECT}', '{leads}', 'ProjectOwner');
               INSERT INTO "OnCallDutyPolicyOwnerTeam" ("version", "projectId", "onCallDutyPolicyId", "teamId")
               VALUES (1, '{PROJECT}', '{owned}', '{night}');"#
        ),
    )
    .await?;
    own(&w, owned, &[DAN, EVE]).await?;
    let to_owners = |owners: &[&str]| {
        let to_each = |owner: &&str| emails([(*owner, NOBODY), (*owner, USED)]);
        owners.iter().flat_map(to_each).collect::<Vec<_>>()
    };
    let (of_owned, of_the_project) = (&["cat", "dan"][..], &["ada"][..]);

    for (kind, first, owners, second, others) in [
        (Kind::Incident, owned, of_owned, nobodys, of_the_project),
        (Kind::Alert, nobodys, of_the_project, owned, of_owned),
    ] {
        let before = w.mail.letters().len();
        open(&w, kind, first).await?;
        let mut expected = to_owners(owners);
        expected.extend(emails([("bob", NOT_REACHED), ("dan", NO_RULE)]));
        expected.sort();
        assert_eq!(told(&w, before), expected, "{kind:?}");

        // Another policy has other owners. The person knows.
        let before = w.mail.letters().len();
        open(&w, kind, second).await?;
        assert_eq!(told(&w, before), to_owners(others), "{kind:?}");

        // Nobody is told of another record.
        let before = w.mail.letters().len();
        for policy in [owned, nobodys] {
            open(&w, kind, policy).await?;
        }
        assert_eq!(told(&w, before), emails([]), "{kind:?}");
    }

    // An episode's rules are others than a record's.
    let before = w.mail.letters().len();
    open(&w, Kind::AlertEpisode, nobodys).await?;
    assert_eq!(told(&w, before).len(), 4);
    Ok(())
}

/// Two policies page Dan. The owners of both are told, each by the policy they own, and whoever
/// owns both once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owners_of_every_policy_that_pages_somebody_are_told() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let payments = w.policy("Payments", &[(&[DAN], 30)]).await?;
    let search = w.policy("Search", &[(&[DAN], 30)]).await?;
    own(&w, payments, &[ADA, CAT]).await?;
    own(&w, search, &[BOB, CAT]).await?;
    assert_eq!(
        told_of_ten(&w, Kind::Incident, payments).await?,
        emails([("ada", USED), ("cat", USED), ("dan", NO_RULE)])
    );
    assert_eq!(
        told_of_ten(&w, Kind::Incident, search).await?,
        emails([("bob", USED)])
    );
    assert_eq!(told_of_ten(&w, Kind::Incident, payments).await?, emails([]));
    for (owner, policy) in [("ada", ">Payments<"), ("bob", ">Search<")] {
        let address = format!("{owner}@example.com");
        let letters = w.mail.letters();
        let letter = letters.iter().find(|mail| mail.to == address);
        let html = letter.map_or("", |mail| mail.html.as_str());
        assert!(html.contains(policy), "{owner}: {html}");
    }
    Ok(())
}

/// Dan's pages arrive by the fallback, and his owner read so. When one reaches nobody later that
/// day, as his one method is gone or the fallback is switched off, both are told of it, and once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_reached_nobody_is_told_of_after_one_that_was_sent_on() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[DAN], 30)]).await?;
    own(&w, policy, &[ADA]).await?;
    for (kind, is_method_gone) in [(Kind::Incident, true), (Kind::AlertEpisode, false)] {
        assert_eq!(
            told_of_ten(&w, kind, policy).await?,
            emails([("ada", USED), ("dan", NO_RULE)]),
            "{kind:?}"
        );
        if is_method_gone {
            verify_dan(&w, false).await?;
        } else {
            set_fallback(&w, false).await?;
        }
        assert_eq!(
            told_of_ten(&w, kind, policy).await?,
            emails([("ada", NOBODY), ("dan", NOT_REACHED)]),
            "{kind:?}"
        );
        // They arrive again, which is no news that day.
        verify_dan(&w, true).await?;
        set_fallback(&w, true).await?;
        assert_eq!(told_of_ten(&w, kind, policy).await?, emails([]), "{kind:?}");
    }
    Ok(())
}

/// The pages of one day reach nobody, arrive, and reach nobody again: the last thing that people
/// read is never that they arrive.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_read_that_pages_arrive_is_told_when_they_do_not_any_more() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[DAN], 30)]).await?;
    own(&w, policy, &[ADA]).await?;
    let sent_on = emails([("ada", USED), ("dan", NO_RULE)]);
    let reached_nobody = emails([("ada", NOBODY), ("dan", NOT_REACHED)]);
    for (is_on, expected) in [
        (false, &reached_nobody[..]),
        (true, &sent_on[..]),
        (false, &reached_nobody[..]),
        (true, &[][..]),
        (false, &[][..]),
    ] {
        set_fallback(&w, is_on).await?;
        let before = w.mail.letters().len();
        open(&w, Kind::Alert, policy).await?;
        assert_eq!(told(&w, before), expected, "the fallback is on: {is_on}");
    }
    Ok(())
}

/// The mail server takes no email for a while, or none to one owner. Whoever got none is told by
/// the next page, and nobody else a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_email_that_was_not_sent_told_nobody() -> TestResult {
    fn refuses() -> EmailError {
        let message = "550 5.7.1 Try again tomorrow".to_string();
        EmailError::Smtp {
            response_code: Some(550),
            response: message.clone(),
            message,
            refused_inline_images: false,
        }
    }
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[DAN], 30)]).await?;
    own(&w, policy, &[ADA, CAT]).await?;

    // The page itself, and the emails to Ada, Cat and Dan.
    w.mail.refuse(Some(refuses));
    open(&w, Kind::Incident, policy).await?;
    assert_eq!(told(&w, 0), emails([]));
    assert!(w.mail.refused() >= 4, "{}", w.mail.refused());

    w.mail.refuse(None);
    w.mail.refuse_to("cat", Some(refuses));
    assert_eq!(
        told_of_ten(&w, Kind::Incident, policy).await?,
        emails([("ada", USED), ("dan", NO_RULE)])
    );

    w.mail.refuse_to("cat", None);
    assert_eq!(
        told_of_ten(&w, Kind::Incident, policy).await?,
        emails([("cat", USED)])
    );
    Ok(())
}

/// Dan's page goes to the one address he verified, and the mail server does not take it. His
/// owner and he read that it reached nobody and why, once that day, and not that it was delivered.
/// They read that of the next one it takes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_its_channel_did_not_take_is_told_of_as_one_that_reached_nobody() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[DAN], 30)]).await?;
    own(&w, policy, &[ADA]).await?;
    give_dan_a_pager(&w).await?;
    let cases: [(Kind, Refusal, &[&str]); 3] = [
        (
            Kind::Incident,
            knows_nobody,
            &["Email: ", "550 5.1.1 &lt;pager&gt; is unknown"],
        ),
        (
            Kind::Alert,
            is_away,
            &["Email: Not sent yet. ", " tries again until the page is answered. Last try: The mail server did not answer."],
        ),
        (
            Kind::AlertEpisode,
            is_silent,
            &["Email: It is not known whether this arrived. ", " sends it again until the page is answered. Last try: The connection broke."],
        ),
    ];
    for (kind, refusal, why) in cases {
        w.mail.refuse_to("pager", Some(refusal));
        assert_eq!(
            told_of_ten(&w, kind, policy).await?,
            emails([("ada", NOBODY), ("dan", NOT_REACHED)]),
            "{kind:?}"
        );
        let noun = noun(kind);
        let to_ada = format!("Dan Rather (dan@example.com) was paged for a Critical {noun} in Acme and the page could not be delivered.");
        let to_dan = format!("You were paged for a Critical {noun} in Acme and we could not deliver it. You have no notification rule for it. We tried the methods you verified instead, and none of them took it so far.");
        let on_no_channel = "They have no notification rule for it. We tried the methods they verified instead, and none of them took it so far, so this page reached them on no channel at all.";
        for (person, subject, said) in [
            ("ada", NOBODY, &[to_ada.as_str(), on_no_channel][..]),
            ("dan", NOT_REACHED, &[to_dan.as_str()][..]),
        ] {
            let letter = last_letter(&w, person, subject);
            for sentence in said.iter().chain(why) {
                assert!(
                    letter.contains(sentence),
                    "{person}, {kind:?}: {sentence}\n{letter}"
                );
            }
        }

        w.mail.refuse_to("pager", None);
        assert_eq!(
            told_of_ten(&w, kind, policy).await?,
            emails([("ada", USED), ("dan", NO_RULE)]),
            "{kind:?}"
        );
        // They read that the pages arrive: the next one that does not is news.
        w.mail.refuse_to("pager", Some(refusal));
        assert_eq!(
            told_of_ten(&w, kind, policy).await?,
            emails([("ada", NOBODY), ("dan", NOT_REACHED)]),
            "{kind:?}"
        );
    }
    Ok(())
}

/// Of the methods a page went to, the emails name those that took it. Dan's account in Slack is
/// one of a workspace that nobody connected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_channels_that_took_a_page_are_named() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[DAN], 30)]).await?;
    own(&w, policy, &[ADA]).await?;
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "UserSlack" ("version", "projectId", "userId", "slackUserId", "isVerified")
               VALUES (1, '{PROJECT}', '{DAN}', 'U0DAN', true)"#
        ),
    )
    .await?;
    let incident = open(&w, Kind::Incident, policy).await?;
    let went_to: Vec<(bool, String)> = sqlx::query_as(
        r#"SELECT "userSlackId" IS NOT NULL, "status" FROM "UserOnCallLogTimeline"
           WHERE "triggeredByIncidentId" = $1 ORDER BY 1"#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        went_to,
        [(false, "Sent".to_string()), (true, "Error".to_string())]
    );
    assert_eq!(told(&w, 0), emails([("ada", USED), ("dan", NO_RULE)]));
    for (person, subject, said) in [
        (
            "ada",
            USED,
            "delivered on their verified Email as a fallback",
        ),
        (
            "dan",
            NO_RULE,
            "We reached you on your verified Email instead.",
        ),
    ] {
        let letter = last_letter(&w, person, subject);
        assert!(letter.contains(said), "{person}: {letter}");
    }
    Ok(())
}

/// Until the mail server answers nobody is told anything, and nobody waits for it: the run and the
/// page go on. The next level is paged as soon as the page is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_became_of_a_page_is_told_once_it_is_known() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[DAN], 30), (&[ADA], 30)]).await?;
    own(&w, policy, &[CAT]).await?;
    give_dan_a_pager(&w).await?;
    let kind = Kind::Incident;
    let answers = w.mail.mail_service.write().await;
    let incident = w.open(kind, Severity::Critical, &[policy]).await?;
    w.levels_paged().await?;
    wait_until("the page is with the mail service", async || {
        Ok(w.mail.in_hand() > 0)
    })
    .await?;
    assert_eq!(
        lines(&w, kind, incident).await?,
        say([["Dan", "Notification Sent", BY_THE_FALLBACK]])
    );
    assert_eq!(
        pages(&w, kind, incident).await?,
        say([["Dan", "Completed", BY_THE_FALLBACK]])
    );
    w.mail.refuse_to("pager", Some(knows_nobody));
    drop(answers);
    assert_eq!(w.wait_for_people(kind, incident, 1).await?, ["Ada"]);
    w.settle().await;
    assert_eq!(told(&w, 0), emails([("cat", NOBODY), ("dan", NOT_REACHED)]));
    Ok(())
}

/// What the emails say, and where they lead. Names are shown as they are and not as HTML.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_email_about_a_missing_rule_says_who_was_paged_for_what() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Pay & <b>Go</b>", &[(&[BOB, DAN], 30)]).await?;
    own(&w, policy, &[ADA]).await?;
    open(&w, Kind::AlertEpisode, policy).await?;
    let site = format!("https://oneuptime.example.com/dashboard/{PROJECT}");
    let rules = format!("{site}/user-settings/on-call-rules?type=alert-episodes");
    let of_policy = format!(
        r#"On-call policy: <a href="{site}/on-call-duty/policies/{policy}">Pay &amp; &lt;b&gt;Go&lt;/b&gt;</a>"#
    );
    let to_do = "Ask them to add a rule for Critical alert episode in User Settings &gt; How to Reach Me, or remove them from the escalation level if they are not meant to be paged for it.";
    for (person, subject, said) in [
        (
            "ada",
            "On-call fallback used in Acme",
            &[
                "Dan Rather (dan@example.com) was paged for a Critical alert episode in Acme, but has no notification rule configured for it.",
                "The page was delivered on their verified Email as a fallback, so nobody was dropped this time.",
                &of_policy,
                to_do,
            ][..],
        ),
        (
            "ada",
            "A page in Acme reached nobody",
            &[
                "Bob Kahn (bob@example.com) was paged for a Critical alert episode in Acme and the page could not be delivered.",
                "They have no notification rule for it and no verified notification method to fall back on, so this page reached them on no channel at all.",
                &of_policy,
                to_do,
            ][..],
        ),
        (
            "dan",
            "You were paged in Acme without a notification rule",
            &[
                "You were paged for a Critical alert episode in Acme, but you have no notification rule configured for it. We reached you on your verified Email instead.",
                &rules,
            ][..],
        ),
        (
            "bob",
            "A page in Acme could not reach you",
            &[
                "You were paged for a Critical alert episode in Acme and we could not deliver it. You have no notification rule for it and no verified notification method to fall back on, so nothing was sent anywhere.",
                &rules,
            ][..],
        ),
    ] {
        let address = format!("{person}@example.com");
        let letters: Vec<_> = w
            .mail
            .letters()
            .into_iter()
            .filter(|mail| mail.to == address && mail.subject == subject)
            .collect();
        assert_eq!(letters.len(), 1, "{person}: {subject}");
        for sentence in said {
            assert!(
                letters[0].html.contains(sentence),
                "{person}: {subject}: {sentence}\n{}",
                letters[0].html
            );
        }
    }
    Ok(())
}

/// People whose rules all go through one channel each: its name, the column of a rule that names a
/// method on it, and the table of these methods with what one has of its own.
const BY_ONE_CHANNEL: [(Uuid, &str, &str, &str, &str); 5] = [
    (
        ADA,
        "SMS",
        "userSmsId",
        r#""UserSMS" ("phone", "verificationCode""#,
        "'+15555550101', '123456'",
    ),
    (
        BOB,
        "Call",
        "userCallId",
        r#""UserCall" ("phone", "verificationCode""#,
        "'+15555550102', '123456'",
    ),
    (
        CAT,
        "WhatsApp",
        "userWhatsAppId",
        r#""UserWhatsApp" ("phone", "verificationCode""#,
        "'+15555550103', '123456'",
    ),
    (
        DAN,
        "Telegram",
        "userTelegramId",
        r#""UserTelegram" ("telegramChatId", "verificationCode""#,
        "'5555550104', '123456'",
    ),
    (
        FAY,
        "Push",
        "userPushId",
        r#""UserPush" ("deviceToken", "deviceType", "deviceName""#,
        "'phone-of-fay', 'iOS', 'Phone'",
    ),
];

/// The people of [`BY_ONE_CHANNEL`], each with an address they verified too. The project has their
/// channels switched off, and the server push.
async fn world_with_channels_off() -> TestResult<Option<OnCallWorld>> {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(None);
    };
    for (person, _, column, table, values) in BY_ONE_CHANNEL {
        run_sql(
            &w.pool,
            format!(
                r#"WITH "method" AS (
                       INSERT INTO {table}, "version", "projectId", "userId", "isVerified")
                       VALUES ({values}, 1, '{PROJECT}', '{person}', true) RETURNING "_id"
                   )
                   UPDATE "UserNotificationRule" SET "userEmailId" = NULL, "{column}" = "method"."_id"
                   FROM "method" WHERE "userId" = '{person}'"#
            ),
        )
        .await?;
    }
    switch_channels(&w, false).await?;
    Ok(Some(w))
}

/// Switches on, or off, SMS, calls, WhatsApp and Telegram in the project and push on the server.
async fn switch_channels(w: &OnCallWorld, are_on: bool) -> TestResult {
    let server = Uuid::nil();
    let is_push_off = !are_on;
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "Project" SET "enableSmsNotifications" = {are_on}, "enableCallNotifications" = {are_on},
                      "enableWhatsAppNotifications" = {are_on}, "enableTelegramNotifications" = {are_on}
               WHERE "_id" = '{PROJECT}';
               INSERT INTO "GlobalConfig" ("_id", "version", "disablePushNotifications")
               VALUES ('{server}', 1, {is_push_off})
               ON CONFLICT ("_id") DO UPDATE SET "disablePushNotifications" = {is_push_off}"#
        ),
    )
    .await
}

/// A page none of whose rules can be sent, because each goes through a channel that is switched
/// off, goes to the person's other methods, and the log names the channel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_whose_rules_go_through_a_channel_that_is_off_goes_to_the_other_methods(
) -> TestResult {
    let w = ou_testkit::or_skip!(world_with_channels_off().await?);
    let everybody = BY_ONE_CHANNEL.map(|(person, ..)| person);
    let names = ["Ada", "Bob", "Cat", "Dan", "Fay"];
    let policy = w.policy("Payments", &[(&everybody, 30)]).await?;
    let of_each = |status: &str, became: &dyn Fn(usize) -> String| {
        let line = |at: usize| {
            let channel = BY_ONE_CHANNEL[at].1;
            let message = format!("Every notification rule for Critical goes through a channel that is switched off ({channel}){}", became(at));
            [names[at].to_string(), status.to_string(), message]
        };
        (0..names.len()).map(line).collect::<Vec<_>>()
    };

    for kind in [Kind::Incident, Kind::AlertEpisode] {
        let record = open(&w, kind, policy).await?;
        let mut notified = w.people_notified(kind, record).await?;
        notified.sort();
        assert_eq!(notified, names, "{kind:?}");
        let by_email = |_: usize| "; notified via fallback (Email).".to_string();
        assert_eq!(
            lines(&w, kind, record).await?,
            of_each("Notification Sent", &by_email),
            "{kind:?}"
        );
        let expected = of_each("Completed", &by_email);
        assert_eq!(pages(&w, kind, record).await?, expected, "{kind:?}");
    }

    // The project pages people by their own rules alone.
    set_fallback(&w, false).await?;
    let record = open(&w, Kind::Incident, policy).await?;
    set_fallback(&w, true).await?;
    let nobody: [&str; 0] = [];
    assert_eq!(w.people_notified(Kind::Incident, record).await?, nobody);
    let by_rules_alone = |_: usize| {
        ", and this project does not fall back on people's verified methods, so this page was not delivered.".to_string()
    };
    let expected = of_each("Error", &by_rules_alone);
    assert_eq!(lines(&w, Kind::Incident, record).await?, expected);
    assert_eq!(pages(&w, Kind::Incident, record).await?, expected);

    // Switched on again, their rules send it.
    switch_channels(&w, true).await?;
    let record = open(&w, Kind::Incident, policy).await?;
    assert_eq!(w.people_notified(Kind::Incident, record).await?, nobody);
    let lines_now = lines(&w, Kind::Incident, record).await?;
    assert_eq!(lines_now.len(), names.len());
    assert!(
        lines_now.iter().all(|line| !line[2].contains("fallback")),
        "{lines_now:?}"
    );
    switch_channels(&w, false).await?;

    // Nothing else of theirs is verified.
    run_sql(
        &w.pool,
        format!(r#"UPDATE "UserEmail" SET "isVerified" = false WHERE "projectId" = '{PROJECT}'"#),
    )
    .await?;
    let record = open(&w, Kind::Incident, policy).await?;
    let full_names: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name"::text FROM "User" WHERE "_id" = ANY($1) ORDER BY "name""#,
    )
    .bind(everybody.to_vec())
    .fetch_all(&w.pool)
    .await?;
    let nothing_else = |at: usize| {
        format!(", and {} has no verified notification method on a channel that is on, so this page could not be delivered.", full_names[at])
    };
    let expected = of_each("Error", &nothing_else);
    assert_eq!(lines(&w, Kind::Incident, record).await?, expected);
    assert_eq!(pages(&w, Kind::Incident, record).await?, expected);
    Ok(())
}

/// Beside a rule that can send the page, one whose channel is off runs as well, so that the log
/// says why nothing went out by it. Nothing falls back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_whose_channel_is_off_is_logged_beside_one_that_pages() -> TestResult {
    let w = ou_testkit::or_skip!(world_with_channels_off().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    w.notify(ADA, 0).await?;
    let record = open(&w, Kind::Incident, policy).await?;
    assert_eq!(w.people_notified(Kind::Incident, record).await?, ["Ada"]);
    assert_eq!(
        lines(&w, Kind::Incident, record).await?,
        say([["Ada", "Notification Sent", "Alert Sent"]])
    );
    let of_each_method: Vec<(bool, String)> = sqlx::query_as(
        r#"SELECT "userSmsId" IS NOT NULL, "status" FROM "UserOnCallLogTimeline"
           WHERE "triggeredByIncidentId" = $1 ORDER BY 1"#,
    )
    .bind(record)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        of_each_method,
        [(false, "Sent".to_string()), (true, "Error".to_string())]
    );
    Ok(())
}

/// The emails about such a page name the channel and say who can turn it on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_email_about_a_channel_that_is_off_says_who_turns_it_on() -> TestResult {
    let w = ou_testkit::or_skip!(world_with_channels_off().await?);
    let policy = w.policy("Payments", &[(&[DAN, FAY], 30)]).await?;
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "OnCallDutyPolicyOwnerUser" ("version", "projectId", "onCallDutyPolicyId", "userId")
               VALUES (1, '{PROJECT}', '{policy}', '{ADA}');
               UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" = '{FAY}'"#
        ),
    )
    .await?;
    open(&w, Kind::Incident, policy).await?;
    let telegram = "This project has Telegram switched off - a Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings &gt; Notifications &gt; Notification Channels.";
    let push = "No push goes out: push notifications are turned off on this server - a server admin can turn them on in the Admin Dashboard, under Settings &gt; Push Notifications.";
    let to_do = "Switch that on again, or ask them to add a rule for Critical incident on another channel in User Settings &gt; How to Reach Me, or remove them from the escalation level if they are not meant to be paged for it.";
    for (person, subject, said) in [
        (
            "ada",
            "On-call fallback used in Acme",
            &[
                "Dan Rather (dan@example.com) was paged for a Critical incident in Acme, but has notification rules for it only on a channel that is switched off (Telegram).",
                "The page was delivered on their verified Email as a fallback, so nobody was dropped this time.",
                telegram,
                to_do,
            ][..],
        ),
        (
            "ada",
            "A page in Acme reached nobody",
            &[
                "Fay Wray (fay@example.com) was paged for a Critical incident in Acme and the page could not be delivered.",
                "They have notification rules for it only on a channel that is switched off (Push), and no verified notification method on a channel that is on, so this page reached them on no channel at all.",
                push,
                to_do,
            ][..],
        ),
        (
            "dan",
            "You were paged in Acme on another channel than your rules name",
            &[
                "You were paged for a Critical incident in Acme, but you have notification rules for it only on a channel that is switched off (Telegram). We reached you on your verified Email instead.",
                telegram,
                "Add a rule on another channel so future pages arrive the way you want them to: ",
            ][..],
        ),
        (
            "fay",
            "A page in Acme could not reach you",
            &[
                "You were paged for a Critical incident in Acme and we could not deliver it. You have notification rules for it only on a channel that is switched off (Push), and no verified notification method on a channel that is on, so nothing was sent anywhere.",
                push,
                "Until you add a verified notification method on another channel, every page like it that is routed to you is lost: ",
            ][..],
        ),
    ] {
        let address = format!("{person}@example.com");
        let letters = w.mail.letters();
        let html = letters
            .iter()
            .find(|mail| mail.to == address && mail.subject == subject)
            .map_or("", |mail| mail.html.as_str());
        for sentence in said {
            assert!(html.contains(sentence), "{person}: {subject}: {sentence}\n{html}");
        }
    }
    Ok(())
}

/// Whoever sends a test page reads what became of it: nobody is told by email, and its line and
/// page give the reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_test_page_without_a_rule_tells_nobody_by_email() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for (person, name, status, message) in [
        (DAN, "Dan", "Notification Sent", BY_THE_FALLBACK),
        (BOB, "Bob", "Error", BOB_HAS_NO_METHOD),
    ] {
        let (code, answer) = w
            .send(
                person,
                Method::POST,
                "/on-call-test-page/page-person",
                Some(&json!({
                    "recordKind": "Incident",
                    "severityId": Kind::Incident.severity(Severity::Critical),
                })),
            )
            .await?;
        assert_eq!(code, StatusCode::OK, "{name}: {answer}");
        on_their_way::finish().await;
        let line: (String, String) = sqlx::query_as(
            r#"SELECT "status", "statusMessage" FROM "OnCallDutyPolicyExecutionLogTimeline"
               WHERE "alertSentToUserId" = $1"#,
        )
        .bind(person)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(line, (status.to_string(), message.to_string()), "{name}");
    }
    assert_eq!(told(&w, 0), emails([]));

    // A page that is none is still told of afterwards.
    let policy = w.policy("Payments", &[(&[DAN], 30)]).await?;
    open(&w, Kind::Incident, policy).await?;
    assert_eq!(told(&w, 0).len(), 1);
    Ok(())
}

//! Several on-call runs page about one record, or somebody has it already (#20937): what the chats
//! are told as one of them reaches nobody, or stops, is what that run did, and who else is on the
//! record. Nobody reads that nobody is paged while somebody is.

use crate::archived_policies_pg::archive;
use crate::deleted_while_paged_pg::{slack_of, RECORDS};
use crate::on_call_world::{
    signed_in, without_links, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT,
    PROJECT,
};
use chrono::{Duration, Utc};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::InteractionProps;
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets,
};
use uuid::Uuid;

const TO_DO: &str = "Check who is on call, or page someone yourself.";

/// What the chats are told of a run that is over.
#[derive(Debug)]
struct Told {
    /// Its own message.
    message: String,
    /// The message of its own that says how it ended, and the line a phone shows of that.
    alarm: String,
    on_a_phone: String,
}

fn told(slack: &RecordedChannels, run: Uuid) -> TestResult<Told> {
    let message = slack.message_of_run(run).ok_or("it has no message")?;
    let ending = message.alarms.iter().find(|alarm| alarm.key == "outcome");
    let ending = ending.ok_or_else(|| format!("no alarm says how it ended: {message:?}"))?;
    Ok(Told {
        alarm: without_links(&ending.markdown),
        on_a_phone: ending.text.clone(),
        message: without_links(&message.markdown),
    })
}

/// A world where Ada is away, and nobody covers for her.
async fn ada_away() -> TestResult<Option<OnCallWorld>> {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(None);
    };
    w.away(ADA, None, Utc::now() + Duration::days(1)).await?;
    Ok(Some(w))
}

/// Primary names Ada alone. While Database pages Bob about the same record, and once he
/// acknowledged it, its messages say so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_that_reaches_nobody_names_who_is_on_the_record() -> TestResult {
    let w = ou_testkit::or_skip!(ada_away().await?);
    let slack = slack_of(&w);
    let primary = w.policy("Primary", &[(&[ADA], 30)]).await?;
    let database = w.policy("Database", &[(&[BOB], 30)]).await?;
    let props = InteractionProps::root();
    for (kind, name) in RECORDS {
        let record = w.open(kind, Severity::Critical, &[database]).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Bob"], "{name}");
        let run = w.start_policy(kind, record, primary, &props).await?;
        w.settle().await;
        let reached_nobody = format!(
            "⚠️ **Primary** paged nobody for **{name}**: none of its escalation rules reached anyone."
        );
        let on_a_phone = format!("Primary could not reach anyone for {name}.");
        let said = told(&slack, run)?;
        let other = "**Database** is paging Bob Kahn.";
        assert_eq!(said.alarm, format!("{reached_nobody} {other}"));
        assert_eq!(
            said.on_a_phone,
            format!("{on_a_phone} Database is paging Bob Kahn.")
        );
        assert!(
            !said.message.contains("Nobody was paged"),
            "{}",
            said.message
        );

        // Somebody starts Primary by hand, who does not know that Bob has it.
        w.move_to(kind, record, State::Acknowledged, &signed_in(BOB))
            .await?;
        let run = w
            .start_policy(kind, record, primary, &signed_in(CAT))
            .await?;
        w.settle().await;
        let said = told(&slack, run)?;
        let noun = name.trim_end_matches(" #1").to_lowercase();
        let other = format!("**Bob Kahn** acknowledged the {noun} already.");
        assert_eq!(said.alarm, format!("{reached_nobody} {other}"));
        let other = other.replace('*', "");
        assert_eq!(said.on_a_phone, format!("{on_a_phone} {other}"));
    }
    Ok(())
}

/// Both policies of a new record start in the same moment. Whatever Database has come to as the
/// message about Primary is written, that does not say that nobody is paged about the record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_policies_that_start_together_are_told_of_together() -> TestResult {
    let w = ou_testkit::or_skip!(ada_away().await?);
    let slack = slack_of(&w);
    let primary = w.policy("Primary", &[(&[ADA], 30)]).await?;
    let database = w.policy("Database", &[(&[BOB], 30)]).await?;
    for (kind, name) in RECORDS {
        let policies = [primary, database];
        let record = w.open(kind, Severity::Critical, &policies).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Bob"], "{name}");
        w.settle().await;
        let runs = w.runs(kind, record).await?;
        let ended = runs.iter().find(|run| run.status != "Executing");
        let said = told(&slack, ended.ok_or("Primary goes on")?.id)?;
        assert!(
            said.alarm.starts_with("⚠️ **Primary** paged nobody for")
                && (said.alarm.ends_with(" **Database** is paging Bob Kahn.")
                    || said.alarm.ends_with(" **Database** is still paging.")),
            "{name}: {said:?}"
        );
    }
    Ok(())
}

/// Bob acknowledged the incident, and Ada asks Cat, who is away, to help him.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_to_somebody_who_is_away_names_who_has_the_record() -> TestResult {
    let w = ou_testkit::or_skip!(ada_away().await?);
    let slack = slack_of(&w);
    w.away(CAT, None, Utc::now() + Duration::days(1)).await?;
    let database = w.policy("Database", &[(&[BOB], 30)]).await?;
    for (kind, name) in [(Kind::Incident, "Incident #1"), (Kind::Alert, "Alert #1")] {
        let record = w.open(kind, Severity::Critical, &[database]).await?;
        w.wait_for_people(kind, record, 1).await?;
        let id = record.to_string();
        let page = DirectPageRequest {
            project_id: PROJECT.to_string(),
            about: if kind == Kind::Incident {
                DirectPageAbout::Incident { id }
            } else {
                DirectPageAbout::Alert { id }
            },
            title: "Checkout down".to_string(),
            targets: DirectPageTargets {
                user_ids: vec![CAT.to_string()],
                ..DirectPageTargets::default()
            },
            asked: DirectPageAsk {
                user_id: Some(ADA.to_string()),
                message: None,
            },
            workflow: None,
            is_observer_page: false,
        };
        let noun = kind.slug();
        for (acknowledges, other) in [
            (false, "**Database** is paging Bob Kahn.".to_string()),
            (
                true,
                format!("**Bob Kahn** acknowledged the {noun} already."),
            ),
        ] {
            if acknowledges {
                w.move_to(kind, record, State::Acknowledged, &signed_in(BOB))
                    .await?;
            }
            let run = w.engine().start_direct_page(page.clone()).await?;
            w.settle().await;
            let said = told(&slack, Uuid::parse_str(&run.execution_log_id)?)?;
            let start = format!(
                "⚠️ **Ada Lovelace** could not reach anyone for **{name}** (Cat Stevens: away until "
            );
            assert!(
                said.alarm.starts_with(&start) && said.alarm.ends_with(&format!("). {other}")),
                "{said:?}"
            );
            let plain = other.replace('*', "");
            assert_eq!(
                said.on_a_phone,
                format!("Ada Lovelace could not reach anyone for {name}. {plain}")
            );
            assert!(
                said.message.contains(&other) && !said.message.contains(TO_DO),
                "{said:?}"
            );
        }
    }
    Ok(())
}

/// Two policies page about a record, and are archived one after the other. That nobody else will be
/// paged is said as the last one stops.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archived_policy_says_that_nobody_else_is_paged_only_when_that_is_so() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let slack = slack_of(&w);
    let primary = w.policy("Primary", &[(&[CAT], 30)]).await?;
    let database = w.policy("Database", &[(&[BOB], 30)]).await?;
    for (kind, name) in RECORDS {
        let policies = [primary, database];
        let record = w.open(kind, Severity::Critical, &policies).await?;
        w.wait_for_people(kind, record, 2).await?;
        w.levels_paged().await?;
        for (policy, pager, left) in [
            (primary, "Primary", "**Database** is paging Bob Kahn."),
            (
                database,
                "Database",
                "Nobody else will be paged: someone needs to take it.",
            ),
        ] {
            archive(&w, policy, true).await?;
            w.run_job(1).await?;
            w.settle().await;
            let runs = w.runs(kind, record).await?;
            let run = runs.iter().find(|run| run.policy == pager);
            assert_eq!(
                told(&slack, run.ok_or("it did not run")?.id)?.alarm,
                format!("⏹️ **{pager}** stopped paging for **{name}** because the policy was archived. {left}")
            );
        }
        for policy in policies {
            archive(&w, policy, false).await?;
        }
    }
    Ok(())
}

/// Nobody else is on the record: with one policy that reaches nobody, with a second one that
/// reaches nobody either, and with one that pages again about what Bob acknowledged and did not
/// resolve. Somebody is asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn somebody_is_asked_for_while_nobody_is_on_the_record() -> TestResult {
    let w = ou_testkit::or_skip!(ada_away().await?);
    let slack = slack_of(&w);
    let primary = w.policy("Primary", &[(&[ADA], 30)]).await?;
    let backup = w.policy("Backup", &[(&[ADA], 30)]).await?;
    let root = InteractionProps::root();
    for (kind, name) in RECORDS {
        let record = w.open(kind, Severity::Critical, &[primary]).await?;
        w.settle().await;
        let first = w.runs(kind, record).await?.first().ok_or("no run")?.id;
        let second = w.start_policy(kind, record, backup, &root).await?;
        w.settle().await;
        for (run, pager) in [(first, "Primary"), (second, "Backup")] {
            let said = told(&slack, run)?;
            assert_eq!(
                said.alarm,
                format!("⚠️ Nobody was paged for **{name}**: no escalation rule of **{pager}** reached anyone. {TO_DO}")
            );
            assert_eq!(
                said.on_a_phone,
                format!("Nobody was paged for {name}: {pager} could not reach anyone")
            );
        }
    }

    let nights = w.policy("Nights", &[(&[BOB], 30)]).await?;
    w.page_again_after(nights, 5).await?;
    let kind = Kind::Incident;
    let record = w.open(kind, Severity::Critical, &[nights]).await?;
    w.wait_for_people(kind, record, 1).await?;
    w.settle().await;
    w.move_to(kind, record, State::Acknowledged, &signed_in(BOB))
        .await?;
    w.away(BOB, None, Utc::now() + Duration::days(1)).await?;
    w.page_again_job(6).await?;
    w.settle().await;
    let runs = w.runs(kind, record).await?;
    let [_, again] = runs.as_slice() else {
        return Err(format!("it did not page again: {runs:?}").into());
    };
    assert_eq!(
        told(&slack, again.id)?.alarm,
        format!("⚠️ **Nights** paged nobody for **Incident #2**: none of its escalation rules reached anyone. {TO_DO}")
    );
    Ok(())
}

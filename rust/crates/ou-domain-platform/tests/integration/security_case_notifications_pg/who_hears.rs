//! Somebody always hears what the people on a case are to know: that it is about to miss a target or
//! missed it, that OneUptime AI handed it over, that a step of it stopped holding. It goes to
//! those on the case who can see it, and when nobody on it can, to the people told about cases at
//! its priority, who read why it goes to them.

use super::kept::STEP;
use super::*;
use ou_domain_platform::security_case_notifications::{
    ai_handed_off_job, step_regressed_job, target_alert_job,
};
use ou_domain_platform::security_case_targets::{CaseTarget, TargetAlertKind};

/// What the people on a case are to know.
#[derive(Debug, Clone, Copy)]
enum News {
    TargetAtRisk,
    TargetMissed,
    HandedOff,
    StepRegressed,
}

impl News {
    const ALL: [Self; 4] = [
        Self::TargetAtRisk,
        Self::TargetMissed,
        Self::HandedOff,
        Self::StepRegressed,
    ];

    const fn is_of_a_target(self) -> bool {
        matches!(self, Self::TargetAtRisk | Self::TargetMissed)
    }
}

impl World {
    /// `person` is on no team of the project any more.
    async fn leaves(&self, person: Uuid) -> TestResult {
        sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1"#)
            .bind(person)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// A High case assigned to `person` and to `team`, to be contained within half an hour. No
    /// notice of it waits.
    async fn case_of(&self, person: Option<Uuid>, team: Option<Uuid>) -> TestResult<Uuid> {
        let case = json!({"title": "Suspicious login", "securityCasePriorityId": self.high});
        let case = self.open(None, case).await?;
        sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "assignedToUserId" = $2, "assignedToTeamId" = $3,
                   "containDueAt" = NOW() + INTERVAL '30 minutes'
               WHERE "_id" = $1"#,
        )
        .bind(case)
        .bind(person)
        .bind(team)
        .execute(&self.pool)
        .await?;
        self.queued_notices().await?;
        Ok(case)
    }

    /// `news` comes of `case`: its notice waits.
    async fn comes(&self, news: News, case: Uuid) -> TestResult {
        let contain = |alert| target_alert_job(self.project, case, CaseTarget::Contain, alert);
        let job = match news {
            News::TargetAtRisk => contain(TargetAlertKind::AtRisk),
            News::TargetMissed => {
                sqlx::query(
                    r#"UPDATE "SecurityCase" SET "containDueAt" = NOW() - INTERVAL '5 minutes'
                       WHERE "_id" = $1"#,
                )
                .bind(case)
                .execute(&self.pool)
                .await?;
                contain(TargetAlertKind::Missed)
            }
            News::HandedOff => ai_handed_off_job(self.project, case, "OutOfCredits"),
            News::StepRegressed => {
                self.step_stops_holding(case).await?;
                step_regressed_job(self.project, case, STEP, "Block 35.205.11.131")
            }
        };
        PgJobQueue::new(self.pool.clone()).enqueue(&job).await?;
        Ok(())
    }

    /// The emails that tell of `news` of a case assigned to `person` and to `team`.
    async fn told(
        &self,
        news: News,
        person: Option<Uuid>,
        team: Option<Uuid>,
    ) -> TestResult<Vec<EmailMessage>> {
        let case = self.case_of(person, team).await?;
        self.comes(news, case).await?;
        assert_eq!(self.send_queued().await?, 1, "{news:?}");
        Ok(self.mailbox.take())
    }
}

/// Ben left with a case of his, Cy's role reads no cases, nor does anybody's on their team, and
/// one team has nobody on it.
#[tokio::test]
async fn a_case_nobody_on_it_can_see_is_told_to_those_who_hear_of_its_priority() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    w.leaves(w.ben).await?;
    let blind = team(&pool, w.project, "Finance", "ProjectMember").await?;
    person(&pool, w.project, blind, "Gil Ode").await?;
    let empty = team(&pool, w.project, "Night shift", "SecurityMember").await?;
    for (assigned_to, person, team) in [
        ("somebody who left", Some(w.ben), None),
        ("somebody who sees no cases", Some(w.cy), None),
        ("a team that sees no cases", None, Some(blind)),
        ("a team with nobody on it", None, Some(empty)),
        ("both", Some(w.ben), Some(blind)),
    ] {
        for news in News::ALL {
            let mail = w.told(news, person, team).await?;
            // Those who hear of High cases and can see them.
            let watchers = to(&["ana", "eve"]);
            assert_eq!(recipients(&mail), watchers, "{news:?}, {assigned_to}");
            let priority = if news.is_of_a_target() {
                "your chosen priority: High and above."
            } else {
                "its priority."
            };
            let why = format!(
                "Nobody this case is assigned to can see it, and you are told about cases at {priority}"
            );
            for mail in mail {
                assert!(mail.html.contains(&why), "{news:?}: {}", mail.html);
            }
        }
    }
    Ok(())
}

/// Ben left, and his case is his team's as well: Eve and Fay hear of it, though Fay hears of no new
/// case, and Ana, who hears of them, does not.
#[tokio::test]
async fn a_case_somebody_on_it_can_see_is_told_to_those_on_it_alone() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    w.leaves(w.ben).await?;
    for news in News::ALL {
        for (person, team, people, why_of_a_target) in [
            (
                w.ben,
                Some(w.soc),
                to(&["eve", "fay"]),
                "You are on SOC, the team this case is assigned to.",
            ),
            (w.fay, None, to(&["fay"]), "This case is assigned to you."),
        ] {
            let mail = w.told(news, Some(person), team).await?;
            assert_eq!(recipients(&mail), people, "{news:?}");
            let why = if news.is_of_a_target() {
                why_of_a_target
            } else {
                "You are on this case."
            };
            for mail in mail {
                assert!(mail.html.contains(why), "{news:?}: {}", mail.html);
            }
        }
    }
    Ok(())
}

/// The database does not say what Eve's team may do, so not whether she can see her case: Ana, who
/// hears of High cases, does not hear of this one, and Eve does as soon as the database says so.
#[tokio::test]
async fn a_case_goes_to_nobody_else_while_the_database_does_not_say_who_can_see_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    for news in News::ALL {
        let case = w.case_of(Some(w.eve), None).await?;
        w.comes(news, case).await?;
        w.says_nothing_of("TeamPermission", "teamId", w.soc).await?;
        let is_done = w.try_once().await?;
        w.says_all_again("TeamPermission").await?;
        assert!(!is_done, "{news:?}");
        assert!(w.mailbox.take().is_empty(), "{news:?}");

        assert!(w.try_once().await?, "{news:?}");
        assert_eq!(recipients(&w.mailbox.take()), to(&["eve"]), "{news:?}");
    }
    Ok(())
}

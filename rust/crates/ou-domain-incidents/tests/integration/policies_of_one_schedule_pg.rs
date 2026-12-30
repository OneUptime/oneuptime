//! Two policies page one schedule, and each may have overrides of its own (#20889). What a shift
//! tells, it tells for each of them: the people its own pages go to hear of it as they come and go,
//! its channels name them, they are reminded of it, and their on-call time counts. The schedule may
//! have overrides of its own as well (#16273), which both follow.

use crate::archived_policies_pg::{
    hand_over, hear_of_shifts, on_call_in, on_call_time, told, NOBODY,
};
use crate::changes_tried_again_pg::in_place_of;
use crate::joined_and_left_pg::Teams;
use crate::on_call_world::{
    without_links, Level, OnCallWorld, TestResult, ADA, BOB, CAT, DAN, EVE, FAY, PROJECT, TEAM,
};
use crate::schedule_handoff_pg::said_of;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{WorkspaceMessage, WorkspaceMessaging, WorkspaceType};
use ou_domain_incidents::policy_runs::shift_reminders::{
    run_shift_reminder_sweep, ShiftReminderDeps, EVENT_BEFORE_SHIFT_STARTS, EVENT_SHIFT_REASSIGNED,
};
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::UserNotificationService;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const OVERRIDE: &str = "OnCallDutyPolicyUserOverride";
const PAGED_SCHEDULE: &str = "OnCallDutyPolicyEscalationRuleSchedule";
const SILENCE: [&str; 0] = [];

/// The schedule of [`Nights`], for an override of its own.
const NIGHTS: &str = "Nights";

/// The schedule Nights, in which Bob is on call until tomorrow, then Cat, then Fay. Payments and
/// Search page whoever is on call in it.
struct Nights {
    w: OnCallWorld,
    schedule: Uuid,
    payments: Uuid,
    search: Uuid,
    channels: Arc<RecordedChannels>,
}

impl Nights {
    async fn new() -> TestResult<Option<Self>> {
        let Some(w) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        hear_of_shifts(&w, &[BOB, CAT, DAN, FAY]).await?;
        let connected = vec![WorkspaceType::Slack];
        let channels = Arc::new(RecordedChannels::connected_to(connected, Vec::new()));
        w.chats
            .fill(Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>);
        let schedule = w.schedule("Nights", &[BOB, CAT, FAY]).await?;
        let level = Level {
            schedules: &[schedule],
            minutes: 5,
            ..Level::default()
        };
        let payments = w.policy_of("Payments", &[level]).await?;
        let search = w.policy_of("Search", &[level]).await?;
        Ok(Some(Self {
            w,
            schedule,
            payments,
            search,
            channels,
        }))
    }

    /// Has `cover` take the pages of `away` over from so many hours on until so many: those of each
    /// policy in `on`, or those of the schedule, by an override of its own, or those of the whole
    /// project.
    async fn covers(
        &self,
        on: &[&str],
        [cover, away]: [Uuid; 2],
        [from, until]: [i64; 2],
    ) -> TestResult<Vec<Uuid>> {
        let scopes = if on.is_empty() {
            vec![("onCallDutyPolicyId", None)]
        } else {
            let scope = |name: &&str| match *name {
                NIGHTS => ("onCallDutyPolicyScheduleId", Some(self.schedule)),
                policy => ("onCallDutyPolicyId", Some(self.policy(policy))),
            };
            on.iter().map(scope).collect()
        };
        let now = Utc::now();
        let mut overrides = Vec::new();
        for (scope, id) in scopes {
            let mut row = json!({
                "projectId": PROJECT,
                "overrideUserId": away,
                "routeAlertsToUserId": cover,
                "startsAt": now + Duration::hours(from),
                "endsAt": now + Duration::hours(until),
            });
            row[scope] = json!(id);
            overrides.push(self.w.create_row(OVERRIDE, row).await?);
        }
        Ok(overrides)
    }

    /// Has the only level of `policy` page the schedule too, from now on.
    async fn is_paged_by(&self, policy: Uuid) -> TestResult<Uuid> {
        let rule: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
        )
        .bind(policy)
        .fetch_one(&self.w.pool)
        .await?;
        let paged = json!({
            "projectId": PROJECT,
            "onCallDutyPolicyId": policy,
            "onCallDutyPolicyEscalationRuleId": rule,
            "onCallDutyPolicyScheduleId": self.schedule,
        });
        self.w.create_row(PAGED_SCHEDULE, paged).await
    }

    fn policy(&self, name: &str) -> Uuid {
        if name == "Payments" {
            self.payments
        } else {
            self.search
        }
    }

    /// Who the channels of Payments, and those of Search, heard is on call now, since the last look.
    fn on_call_in_channels(&self) -> [Vec<String>; 2] {
        let posted = self.channels.take();
        [self.payments, self.search].map(|policy| said_to_be_on_call(&posted, policy))
    }

    /// Whom what was emailed to since the first `before` emails, once all is sent.
    async fn told_since(&self, before: usize) -> Vec<(String, String)> {
        notices_on_their_way::finish().await;
        let mut sent = self.w.mail.sent().split_off(before);
        sent.sort();
        sent
    }

    /// Has each of `people` reminded a day before a shift of theirs, and told of one they lose.
    async fn remind(&self, people: &[Uuid]) -> TestResult {
        for person in people {
            for event in [EVENT_BEFORE_SHIFT_STARTS, EVENT_SHIFT_REASSIGNED] {
                sqlx::query(
                    r#"INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByEmail")
                       VALUES (1, $1, $2, $3, true)"#,
                )
                .bind(PROJECT)
                .bind(person)
                .bind(event)
                .execute(&self.w.pool)
                .await?;
            }
            sqlx::query(
                r#"INSERT INTO "UserOnCallShiftReminder" ("version", "projectId", "userId", "minutesBeforeShift")
                   VALUES (1, $1, $2, 1440)"#,
            )
            .bind(PROJECT)
            .bind(person)
            .execute(&self.w.pool)
            .await?;
        }
        Ok(())
    }

    /// Reminds people of the shifts that begin a day after `now`.
    async fn remind_at(&self, now: DateTime<Utc>) -> TestResult {
        let workers = self.w.workers();
        let reminders = ShiftReminderDeps {
            pool: &self.w.pool,
            oncall_store: self.w.store.as_ref(),
            notifications: &UserNotificationService::from_executor_deps(&workers),
            public_base_url: &workers.public_base_url(),
            cache: None,
        };
        let swept = run_shift_reminder_sweep(&reminders, now, &|| false).await?;
        assert_eq!(swept.errors, 0, "{swept:?}");
        Ok(())
    }

    /// Whom what was said to of the shifts ahead since the last look, with the policies each email
    /// names, but not in how many hours the shift begins.
    async fn reminded(&self) -> Vec<String> {
        notices_on_their_way::finish().await;
        let mut said: Vec<String> = self
            .w
            .mail
            .letters()
            .into_iter()
            .filter(|mail| !mail.subject.starts_with("You are "))
            .map(|mail| {
                let person = mail.to.split('@').next().unwrap_or_default().to_string();
                let subject = match (
                    mail.subject.split_once(" in "),
                    mail.subject.rsplit_once(": "),
                ) {
                    (Some((says, _)), Some((_, schedule))) => format!("{says}: {schedule}"),
                    _ => mail.subject,
                };
                let policies = ["Payments", "Search"];
                let policies: Vec<&str> = policies
                    .into_iter()
                    .filter(|policy| mail.html.contains(policy))
                    .collect();
                format!("{person}: {subject} [{}]", policies.join(", "))
            })
            .collect();
        self.w.mail.empty();
        said.sort();
        said
    }
}

/// Whom `posted` says to be on call now for `policy`, each once.
fn said_to_be_on_call(posted: &[WorkspaceMessage], policy: Uuid) -> Vec<String> {
    let mut people: Vec<String> = said_of(posted, policy)
        .into_iter()
        .filter_map(|(.., in_slack, _)| {
            let line = without_links(&in_slack);
            let (person, _) = line
                .strip_prefix("📞 ")?
                .split_once(" is now on call for ")?;
            Some(person.to_string())
        })
        .collect();
    people.dedup();
    people
}

/// What the people of Payments and of Search are told, sorted: that they are `what` on-call for it.
fn news<const N: usize>(told_what: [([&str; 2], &str); N]) -> Vec<(String, String)> {
    let mut news: Vec<(String, String)> = told_what
        .into_iter()
        .flat_map(|([payments, search], what)| {
            [(payments, "Payments"), (search, "Search")].map(|(person, policy)| {
                told(person, &format!("You are {what} on-call for {policy}"))
            })
        })
        .collect();
    news.sort();
    news
}

/// Cat is away for her shift, which begins tomorrow, and Dan covers for her: on both policies, on
/// one of them, in the schedule, or in the whole project.
#[tokio::test]
async fn a_shift_is_told_for_each_policy_to_whom_it_pages() -> TestResult {
    let (dan, cat) = (("dan", "Dan Rather"), ("cat", "Cat Stevens"));
    for (covered_on, [payments, search]) in [
        (&["Payments", "Search"][..], [dan, dan]),
        (&["Payments"], [dan, cat]),
        (&["Search"], [cat, dan]),
        (&[NIGHTS], [dan, dan]),
        (&[], [dan, dan]),
    ] {
        let nights = ou_testkit::or_skip!(Nights::new().await?);
        let w = &nights.w;
        nights.covers(covered_on, [DAN, CAT], [12, 60]).await?;
        let has_it = [payments.0, search.0];
        assert_eq!(
            hand_over(w, Utc::now()).await?,
            news([(["bob"; 2], "now"), (has_it, "next")]),
            "{covered_on:?}"
        );
        nights.channels.take();

        let tomorrow = Utc::now() + Duration::days(1);
        assert_eq!(
            hand_over(w, tomorrow).await?,
            news([
                (["bob"; 2], "no longer"),
                (has_it, "now"),
                (["fay"; 2], "next")
            ]),
            "{covered_on:?}"
        );
        assert_eq!(
            nights.on_call_in_channels(),
            [[payments.1], [search.1]],
            "{covered_on:?}"
        );
        let first_name = |name: &str| name.split(' ').next().unwrap_or_default().to_string();
        assert_eq!(
            on_call_time(w).await?,
            [
                format!("Payments: {} on Nights", first_name(payments.1)),
                format!("Search: {} on Nights", first_name(search.1)),
            ],
            "{covered_on:?}"
        );
        // Nobody is told of it again.
        let a_minute_later = tomorrow + Duration::minutes(1);
        assert_eq!(hand_over(w, a_minute_later).await?, NOBODY);
        assert_eq!(nights.on_call_in_channels(), [SILENCE, SILENCE]);
    }
    Ok(())
}

/// Bob is on call until tomorrow. Dan covers for him from now on: on Payments, then on Search too.
#[tokio::test]
async fn an_override_added_or_removed_during_a_shift_is_told_at_once_for_its_policy() -> TestResult
{
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    w.tell_schedule_changes(&w.workers());
    hand_over(w, Utc::now()).await?;
    nights.channels.take();

    let dan = ["Dan Rather"].map(str::to_string);
    let bob = ["Bob Kahn"].map(str::to_string);
    let mut overrides = Vec::new();
    for (policy, in_channels) in [("Payments", [&dan[..], &[]]), ("Search", [&[], &dan])] {
        let before = w.mail.sent().len();
        overrides.extend(nights.covers(&[policy], [DAN, BOB], [-1, 60]).await?);
        assert_eq!(
            nights.told_since(before).await,
            in_place_of(policy, "dan", "bob")
        );
        assert_eq!(nights.on_call_in_channels(), in_channels, "{policy}");
    }
    let both = ["Payments: Dan on Nights", "Search: Dan on Nights"];
    assert_eq!(on_call_time(w).await?, both);
    // Bob is away on neither for the project, so the schedule itself has him.
    assert_eq!(
        on_call_in(w, nights.schedule).await?.as_deref(),
        Some("Bob")
    );

    for (removed, policy, in_channels) in [
        (overrides[0], "Payments", [&bob[..], &[]]),
        (overrides[1], "Search", [&[], &bob]),
    ] {
        let before = w.mail.sent().len();
        w.delete(OVERRIDE, removed).await?;
        assert_eq!(
            nights.told_since(before).await,
            in_place_of(policy, "bob", "dan")
        );
        assert_eq!(nights.on_call_in_channels(), in_channels, "{policy}");
    }
    let both = ["Payments: Bob on Nights", "Search: Bob on Nights"];
    assert_eq!(on_call_time(w).await?, both);
    assert_eq!(hand_over(w, Utc::now()).await?, NOBODY);
    Ok(())
}

/// Bob is on call in Nights, and in Days, which Support pages. Dan covers for him in Nights alone:
/// for Payments, for Search, and for Billing, which pages Nights later on. In Days he stays on call
/// (#16273).
#[tokio::test]
async fn an_override_of_the_schedule_is_told_for_each_policy_and_changes_no_other_schedule(
) -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    let days = w.schedule("Days", &[BOB, CAT]).await?;
    let level = Level {
        schedules: &[days],
        minutes: 5,
        ..Level::default()
    };
    w.policy_of("Support", &[level]).await?;
    w.tell_schedule_changes(&w.workers());
    hand_over(w, Utc::now()).await?;
    nights.channels.take();
    let of_both = |begun: &str, ended: &str| {
        let mut told = in_place_of("Payments", begun, ended);
        told.extend(in_place_of("Search", begun, ended));
        told.sort();
        told
    };

    let before = w.mail.sent().len();
    let own = nights.covers(&[NIGHTS], [DAN, BOB], [-1, 60]).await?;
    assert_eq!(nights.told_since(before).await, of_both("dan", "bob"));
    let dan = ["Dan Rather"].map(str::to_string);
    assert_eq!(nights.on_call_in_channels(), [&dan, &dan]);
    assert_eq!(
        on_call_time(w).await?,
        [
            "Payments: Dan on Nights",
            "Search: Dan on Nights",
            "Support: Bob on Days"
        ]
    );
    let on_call = async || -> TestResult<[Option<String>; 2]> {
        Ok([
            on_call_in(w, nights.schedule).await?,
            on_call_in(w, days).await?,
        ])
    };
    assert_eq!(
        on_call().await?,
        ["Dan", "Bob"].map(|name| Some(name.to_string()))
    );

    // Nobody books it again for a policy that pages Nights from now on: Dan is told of the policy,
    // as whoever is on call in a schedule is.
    let billing = w.policy("Billing", &[(&[ADA], 5)]).await?;
    nights.is_paged_by(billing).await?;
    let added = "You have been added to the on-call policy Billing for schedule Nights";
    assert_eq!(w.told_of_policies().await?, [told("dan", added)]);
    assert_eq!(
        on_call_time(w).await?,
        [
            "Billing: Dan on Nights",
            "Payments: Dan on Nights",
            "Search: Dan on Nights",
            "Support: Bob on Days"
        ]
    );

    let before = w.mail.sent().len();
    for cover in own {
        w.delete(OVERRIDE, cover).await?;
    }
    let mut back = of_both("bob", "dan");
    back.extend(in_place_of("Billing", "bob", "dan"));
    back.sort();
    assert_eq!(nights.told_since(before).await, back);
    assert_eq!(
        on_call().await?,
        ["Bob", "Bob"].map(|name| Some(name.to_string()))
    );
    Ok(())
}

/// Bob is away for the day: Fay covers for him on Payments, and nobody on Search. For two hours of
/// it Dan covers for him in Nights, whichever policy pages it, and then each is as before (#16273).
#[tokio::test]
async fn the_schedule_s_own_override_comes_before_a_policy_s_while_it_lasts() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    let now = Utc::now();
    nights.covers(&["Payments"], [FAY, BOB], [-1, 20]).await?;
    nights.covers(&[NIGHTS], [DAN, BOB], [2, 4]).await?;
    for (hours, [payments, search]) in [
        (0, ["Fay", "Bob"]),
        (2, ["Dan", "Dan"]),
        (4, ["Fay", "Bob"]),
    ] {
        let at = now + Duration::hours(hours) + Duration::minutes(1);
        hand_over(w, at).await?;
        assert_eq!(
            on_call_time(w).await?,
            [
                format!("Payments: {payments} on Nights"),
                format!("Search: {search} on Nights")
            ],
            "after {hours} hours"
        );
        // The schedule names whom Search pages: it has no override of its own.
        assert_eq!(
            on_call_in(w, nights.schedule).await?.as_deref(),
            Some(search),
            "after {hours} hours"
        );
    }
    Ok(())
}

/// Dan covers for Bob on Payments for two hours of his shift: from two hours on, until four.
#[tokio::test]
async fn an_override_that_begins_and_ends_during_a_shift_is_told_for_its_policy() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    let now = Utc::now();
    nights.covers(&["Payments"], [DAN, BOB], [2, 4]).await?;
    let to_payments =
        |person: &str, what: &str| told(person, &format!("You are {what} on-call for Payments"));
    for (hours, expected) in [
        (0, news([(["bob"; 2], "now"), (["dan", "cat"], "next")])),
        (
            2,
            vec![
                to_payments("bob", "next"),
                to_payments("bob", "no longer"),
                to_payments("dan", "now"),
            ],
        ),
        (
            4,
            vec![
                to_payments("bob", "now"),
                to_payments("cat", "next"),
                to_payments("dan", "no longer"),
            ],
        ),
        (
            24,
            news([
                (["bob"; 2], "no longer"),
                (["cat"; 2], "now"),
                (["fay"; 2], "next"),
            ]),
        ),
    ] {
        let at = now + Duration::hours(hours) + Duration::minutes(1);
        assert_eq!(hand_over(w, at).await?, expected, "after {hours} hours");
        let a_minute_later = at + Duration::minutes(1);
        assert_eq!(hand_over(w, a_minute_later).await?, NOBODY, "{hours}");
    }
    Ok(())
}

/// Billing has Dan cover for Bob before it pages the schedule.
#[tokio::test]
async fn a_policy_that_pages_a_schedule_from_now_on_tells_only_whom_it_pages() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    w.tell_schedule_changes(&w.workers());
    hand_over(w, Utc::now()).await?;
    let billing = w.policy("Billing", &[(&[ADA], 5)]).await?;
    let tomorrow = Utc::now() + Duration::days(1);
    w.away_from(Some(billing), BOB, Some(DAN), tomorrow).await?;

    let before = w.mail.sent().len();
    let row = nights.is_paged_by(billing).await?;
    // Bob never was on call for it.
    assert_eq!(
        nights.told_since(before).await,
        [told("dan", "You are now on-call for Billing")]
    );
    let of_the_others = ["Payments: Bob on Nights", "Search: Bob on Nights"];
    let mut on_call = vec!["Billing: Dan on Nights"];
    on_call.extend(of_the_others);
    assert_eq!(on_call_time(w).await?, on_call);

    let before = w.mail.sent().len();
    w.delete(PAGED_SCHEDULE, row).await?;
    assert_eq!(nights.told_since(before).await, NOBODY);
    assert_eq!(on_call_time(w).await?, of_the_others);
    Ok(())
}

/// Eve was only invited, and covers for Bob on Payments.
#[tokio::test]
async fn whoever_joins_while_they_cover_on_one_policy_is_on_call_for_that_one() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    w.hear_of_policies(&[EVE]).await?;
    let teams = Teams::of(w)?;
    let invitation = teams.add(TEAM, EVE, false).await?;
    let tomorrow = Utc::now() + Duration::days(1);
    w.away_from(Some(nights.payments), BOB, Some(EVE), tomorrow)
        .await?;
    hand_over(w, Utc::now()).await?;
    assert_eq!(on_call_time(w).await?, ["Search: Bob on Nights"]);
    nights.channels.take();

    teams.accept(invitation).await?;
    assert_eq!(
        w.told_of_policies().await?,
        [told(
            "eve",
            "You have been added to the on-call policy Payments"
        )]
    );
    let joined = ["Eve Curie has joined the project and"].map(str::to_string);
    assert_eq!(nights.on_call_in_channels(), [&joined[..], &[]]);
    let both = ["Payments: Eve on Nights", "Search: Bob on Nights"];
    assert_eq!(on_call_time(w).await?, both);
    Ok(())
}

/// Cat's shift begins within a day, and Dan covers for her as in the first test.
#[tokio::test]
async fn a_reminder_names_the_policies_that_page_its_reader() -> TestResult {
    for (covered_on, expected) in [
        (
            &["Payments"][..],
            &[
                "cat: On-call: Nights [Search]",
                "dan: On-call: Nights [Payments]",
            ][..],
        ),
        (
            &["Payments", "Search"],
            &["dan: On-call: Nights [Payments, Search]"],
        ),
        (&[NIGHTS], &["dan: On-call: Nights [Payments, Search]"]),
        (&[], &["dan: On-call: Nights [Payments, Search]"]),
    ] {
        let nights = ou_testkit::or_skip!(Nights::new().await?);
        nights.remind(&[CAT, DAN, FAY]).await?;
        nights.covers(covered_on, [DAN, CAT], [12, 60]).await?;
        // Nights began an hour ago.
        let a_day_before = Utc::now() - Duration::minutes(45);
        nights.remind_at(a_day_before).await?;
        assert_eq!(nights.reminded().await, expected, "{covered_on:?}");
        nights.remind_at(a_day_before).await?;
        assert_eq!(nights.reminded().await, SILENCE, "{covered_on:?}");
    }
    Ok(())
}

/// Cat was reminded of her shift. Then Dan takes it over on Payments, and Fay on Search, and Cat has
/// it back, one policy after the other.
#[tokio::test]
async fn a_shift_is_lost_with_the_last_policy_that_pages_its_person() -> TestResult {
    let nights = ou_testkit::or_skip!(Nights::new().await?);
    let w = &nights.w;
    nights.remind(&[CAT, DAN, FAY]).await?;
    hand_over(w, Utc::now()).await?;
    w.mail.empty();
    nights.remind_at(Utc::now() - Duration::minutes(45)).await?;
    let reminded = ["cat: On-call: Nights [Payments, Search]"];
    assert_eq!(nights.reminded().await, reminded);
    w.tell_schedule_changes(&w.workers());

    let on_payments = nights.covers(&["Payments"], [DAN, CAT], [12, 60]).await?;
    assert_eq!(
        nights.reminded().await,
        ["dan: Heads up: on-call: Nights [Payments]"]
    );
    let on_search = nights.covers(&["Search"], [FAY, CAT], [12, 60]).await?;
    assert_eq!(
        nights.reminded().await,
        [
            "cat: Your on-call shift on Nights is now covered by Dan Rather and Fay Wray []",
            "fay: Heads up: on-call: Nights [Search]",
        ]
    );

    for (removed, expected) in [
        (
            on_search,
            &[
                "cat: Heads up: on-call: Nights [Search]",
                "fay: Your on-call shift on Nights is now covered by Cat Stevens and Dan Rather []",
            ][..],
        ),
        (
            on_payments,
            &["dan: Your on-call shift on Nights is now covered by Cat Stevens []"],
        ),
    ] {
        for cover in removed {
            w.delete(OVERRIDE, cover).await?;
        }
        assert_eq!(nights.reminded().await, expected);
    }
    Ok(())
}

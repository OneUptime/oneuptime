//! What a page says before it goes out and of whom it reached. Who may page whom about what is
//! tested through the server's own hooks, where a workflow pages and where a chat does.

use super::targets::{NamedTarget, Person, ResolvedTargets};
use super::words::{as_sentence, join_names, summary_of, Names};
use super::*;
use crate::escalation::{DirectPageNotPaged, DirectPageNotPagedReason, DirectPagePaged};
use chrono::{TimeZone, Utc};
use ou_notifications::on_call_pages::PageTargets;

fn strings(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| (*text).to_string()).collect()
}

/// `assertRequestIsWellFormed`, asked before anything is read.
#[test]
fn a_page_names_somebody_something_and_no_more_than_a_hundred() {
    let refused = |targets: PageTargets, title: Option<&str>, as_observers| {
        let about = match title {
            Some(title) => PageAbout::NewAlert {
                title: title.to_string(),
                description: None,
                severity_id: None,
                root_cause: None,
            },
            None => PageAbout::Record {
                kind: PageRecordKind::Alert,
                id: Uuid::new_v4(),
                message: None,
            },
        };
        let request = PageRequest {
            project_id: Uuid::new_v4(),
            targets,
            about,
            as_observers,
            props: InteractionProps::default(),
        };
        match assert_well_formed(&request) {
            Err(PageError::Refused(words)) => Some(words),
            _ => None,
        }
    };
    let people = |count| PageTargets {
        user_ids: vec![Uuid::new_v4(); count],
        ..PageTargets::default()
    };
    assert_eq!(
        refused(people(0), None, false).as_deref(),
        Some("A page needs somebody to page: a person, a team, an on-call schedule or an on-call policy.")
    );
    // Whatever they are, they are counted together.
    let too_many = PageTargets {
        user_emails: strings(&["ada@example.com"]),
        ..people(100)
    };
    assert_eq!(
        refused(too_many, None, false).as_deref(),
        Some("A page names at most 100 people, teams, on-call schedules and on-call policies. This one names 101.")
    );
    assert_eq!(refused(people(100), None, false), None);
    assert_eq!(
        refused(people(1), Some("  "), false).as_deref(),
        Some("A page about something new needs a title: it is what the people paged are told.")
    );
    assert_eq!(
        refused(people(1), Some("Queue stuck"), true).as_deref(),
        Some("Observers are kept informed about an incident or an alert that is already there, while somebody else responds. To page about something new, page responders.")
    );
    assert_eq!(refused(people(1), Some("Queue stuck"), false), None);
    assert_eq!(refused(people(1), None, true), None);
}

/// What whoever asks is told of everybody, in Node's words (`describePagedPerson`,
/// `nameOutcome`, `getSummary`).
#[test]
fn a_summary_says_who_was_paged_through_what_and_who_was_not_and_why() {
    let person = |name: Option<&str>, email: Option<&str>| Person {
        id: Uuid::new_v4(),
        name: name.map(str::to_string),
        email: email.map(str::to_string),
    };
    let (ada, bob, nobody) = (
        person(Some("Ada"), Some("ada@example.com")),
        person(Some("  "), Some("bob@example.com")),
        person(None, None),
    );
    let target = |name: &str| NamedTarget {
        id: Uuid::new_v4(),
        name: name.to_string(),
    };
    let (sre, rota) = (target("SRE"), target("Primary rota"));
    let targets = ResolvedTargets {
        teams: vec![sre.clone()],
        schedules: vec![rota.clone()],
        ..ResolvedTargets::default()
    };
    let names = Names {
        people: [&ada, &bob, &nobody]
            .into_iter()
            .map(|person| (person.id, person.clone()))
            .collect(),
        targets: &targets,
    };
    let id = |id: Uuid| Some(id.to_string());
    let paged = |user: &Person, team, schedule, covering: Option<&Person>| DirectPagePaged {
        user_id: user.id.to_string(),
        covering_for_user_id: covering.map(|person| person.id.to_string()),
        team_id: team,
        schedule_id: schedule,
        already_paged_by_execution_log_id: None,
    };
    let described = [
        names.describe(&paged(&ada, None, None, None)),
        names.describe(&paged(&ada, id(sre.id), None, None)),
        names.describe(&paged(&bob, None, id(rota.id), Some(&ada))),
        names.describe(&paged(&nobody, None, None, Some(&bob))),
    ];
    assert_eq!(
        described,
        [
            "Ada",
            "Ada (member of SRE)",
            "bob@example.com (on call in Primary rota, covering for Ada)",
            "Someone (covering for bob@example.com)",
        ]
    );

    let skipped = |reason, user: Option<&Person>, target: Option<Uuid>, away_until| {
        names.why_not(&DirectPageNotPaged {
            reason,
            user_id: user.map(|person| person.id.to_string()),
            team_id: target.map(|id| id.to_string()),
            schedule_id: target.map(|id| id.to_string()),
            away_until,
        })
    };
    let friday = Utc.with_ymd_and_hms(2026, 12, 25, 9, 30, 0).single();
    for (said, expected) in [
        (
            skipped(DirectPageNotPagedReason::Away, Some(&ada), None, friday),
            "Ada was not paged: they are away until 2026-12-25 09:30 UTC, and nobody is named to cover for them.",
        ),
        (
            skipped(DirectPageNotPagedReason::Away, Some(&ada), None, None),
            "Ada was not paged: they are away, and nobody is named to cover for them.",
        ),
        (
            skipped(DirectPageNotPagedReason::NotAProjectMember, Some(&bob), None, None),
            "bob@example.com was not paged: they are not a member of this project.",
        ),
        (
            skipped(DirectPageNotPagedReason::NobodyOnCall, None, Some(rota.id), None),
            "Nobody is on call in schedule Primary rota right now.",
        ),
        (
            skipped(DirectPageNotPagedReason::EmptyTeam, None, Some(sre.id), None),
            "Team SRE has no members.",
        ),
        (
            skipped(DirectPageNotPagedReason::EmptyTeam, None, None, None),
            "Team (unnamed) has no members.",
        ),
        (
            skipped(DirectPageNotPagedReason::PageNotSent, Some(&ada), None, None),
            "Ada was not paged: none of their notification rules or methods could reach them.",
        ),
    ] {
        assert_eq!(said, expected);
    }

    let not_paged = strings(&["Team SRE has no members."]);
    let started = [StartedPolicy {
        id: Uuid::new_v4(),
        name: "Primary".to_string(),
        run_id: None,
    }];
    assert_eq!(
        summary_of("Alert #8", &described[..2], &started, &not_paged, true),
        "Paged Ada and Ada (member of SRE) as observers about Alert #8. Started on-call policy Primary as observers for Alert #8. Team SRE has no members."
    );
    assert_eq!(
        summary_of("Incident INC-4", &[], &[], &not_paged, false),
        "Nobody was paged about Incident INC-4. Team SRE has no members."
    );
    let letters = strings(&["A", "B", "C", "D", "E", "F", "G"]);
    for (count, joined) in [
        (0, ""),
        (1, "A"),
        (2, "A and B"),
        (3, "A, B and C"),
        (5, "A, B, C, D and E"),
        (6, "A, B, C, D, E and 1 other"),
        (7, "A, B, C, D, E and 2 others"),
    ] {
        assert_eq!(join_names(&letters[..count]), joined);
    }
    assert_eq!(as_sentence(" It is gone "), "It is gone.");
    assert_eq!(as_sentence("Is it?"), "Is it?");
}

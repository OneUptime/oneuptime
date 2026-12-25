//! What the record of a notification says, in the status message people read on it and in the
//! feed (`SubscriberNotificationDeliveryRecord.test.ts`).

use super::*;
use crate::executors::status_page_subscribers::delivery_record::*;

const ALL_SENT: &str = "Notifications sent successfully to all subscribers.";

fn page(name: &str, sent: &[(Channel, usize)], failed: &[(Channel, usize)]) -> PageDelivery {
    let mut page = PageDelivery::to(name, None);
    for (counts, outcome) in [(sent, Outcome::Sent), (failed, Outcome::Failed)] {
        for (channel, count) in counts {
            for _ in 0..*count {
                page.count(*channel, outcome);
            }
        }
    }
    page
}

fn record(pages: Vec<PageDelivery>) -> DeliveryRecord {
    DeliveryRecord {
        pages,
        ..DeliveryRecord::default()
    }
}

#[test]
fn a_notification_that_fell_short_says_where_and_what_retry_does() {
    let record = record(vec![
        page("Site 03", &[(Channel::Email, 41)], &[]),
        page(
            "Site 07",
            &[(Channel::Email, 16), (Channel::Webhook, 3)],
            &[(Channel::Email, 2)],
        ),
        PageDelivery::passed_over("Site 09", PassedOver::Hides("incidents")),
    ]);
    assert_eq!(record.settlement().status(), "Failed");
    assert_eq!(
        record.markdown().as_str(),
        "**Status pages:**\n\n\
         - **Site 03**: 41 email sent.\n\
         - **Site 07**: 16 email, 3 webhook sent; 2 email failed.\n\
         - **Site 09**: not sent, this status page does not show incidents."
    );
    let counted = "Not every subscriber was sent this notification: 2 of 62 messages failed. \
                   Site 03: 41 email sent. Site 07: 16 email, 3 webhook sent; 2 email failed.";
    assert_eq!(
        record.status_message(ALL_SENT, false),
        format!(
            "{counted} Retry sends it again to every status page, including the subscribers who \
             already got it."
        )
    );
    assert_eq!(
        record.status_message(ALL_SENT, true),
        format!(
            "{counted} Retry sends it again only to the status pages that were not sent it in \
             full: Site 07."
        )
    );
}

#[test]
fn a_notification_that_reached_everyone_counts_what_each_page_was_sent() {
    let every_channel = [
        (Channel::Webhook, 1),
        (Channel::MicrosoftTeams, 2),
        (Channel::Slack, 3),
        (Channel::Sms, 4),
        (Channel::Email, 18),
    ];
    let mut second = page("Site 07", &every_channel, &[]);
    for subject in ["[Incident] Checkout down", "[Incident] Something else"] {
        second.note_subject(subject);
    }
    let record = record(vec![
        page("Site 03", &[(Channel::Email, 1)], &[]),
        second,
        PageDelivery::passed_over("Site 09", PassedOver::AlreadyNotified),
    ]);
    assert_eq!(record.settlement().status(), "Success");
    let counted = "18 email, 4 SMS, 3 Slack, 2 Microsoft Teams, 1 webhook sent.";
    assert_eq!(
        record.status_message(ALL_SENT, true),
        format!("{ALL_SENT} Site 03: 1 email sent. Site 07: {counted}")
    );
    assert_eq!(
        record.markdown().as_str(),
        format!(
            "**Status pages:**\n\n- **Site 03**: 1 email sent.\n\
             - **Site 07**: {counted} Subject: \"\\[Incident\\] Checkout down\".\n\
             - **Site 09**: not sent again, its subscribers were already sent this notification."
        )
    );
}

#[test]
fn a_notification_that_stopped_part_way_says_so() {
    let stopped = |name: &str, sent: usize, why: Stopped| {
        let mut page = page(name, &[(Channel::Email, sent)], &[]);
        page.stop(why);
        page
    };
    let late = record(vec![
        page("Site 03", &[(Channel::Email, 5)], &[]),
        stopped("Site 07", 3, Stopped::OutOfTime),
        PageDelivery::passed_over("Site 09", PassedOver::OutOfTime),
    ]);
    assert_eq!(late.settlement().status(), "Failed");
    assert_eq!(
        late.status_message(ALL_SENT, true),
        "Not every subscriber was sent this notification. The send ran out of time before it \
         reached every subscriber. Site 03: 5 email sent. Site 07: 3 email sent, then the send \
         ran out of time. Site 09: not sent, the send ran out of time before it reached this \
         status page. Retry sends it again only to the status pages that were not sent it in \
         full: Site 07 and Site 09."
    );
    assert_eq!(
        late.markdown().as_str(),
        "**Status pages:**\n\n\
         - **Site 03**: 5 email sent.\n\
         - **Site 07**: 3 email sent. The send ran out of time part-way through this status \
         page, so some of its subscribers were not sent it.\n\
         - **Site 09**: not sent, the send ran out of time before it reached this status page."
    );

    let failed = record(vec![stopped("Site 03", 2, Stopped::Failed)]);
    assert_eq!(
        failed.status_message(ALL_SENT, false),
        "Not every subscriber was sent this notification. Sending to a status page failed \
         part-way. Site 03: 2 email sent, then sending failed part-way. Retry sends it again to \
         every status page, including the subscribers who already got it."
    );
    let line = "- **Site 03**: 2 email sent. Sending to this status page failed part-way, so \
                some of its subscribers may not have been sent it.";
    assert!(failed.markdown().as_str().ends_with(line));
}

/// A notification that reached nobody must not say that everyone was told.
#[test]
fn a_notification_that_told_nobody_says_why() {
    let nobody = "Not sent to any subscriber: no status page was sent this notification.";
    let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    let left_out = DeliveryRecord {
        left_out: LeftOutPages {
            outside_scope: names(&["Site 09"]),
            only_shows_scoped: names(&["Site 03", "Site 07"]),
        },
        ..DeliveryRecord::default()
    };
    let passed_over = record(vec![
        PageDelivery::passed_over("Site 03", PassedOver::Hides("episodes")),
        PageDelivery::passed_over("Site 07", PassedOver::NotificationsOff),
    ]);
    let unread = record(vec![page("Site 03", &[], &[])]);
    let blocked = DeliveryRecord {
        is_project_blocked: true,
        ..DeliveryRecord::default()
    };
    for (record, status, message, markdown) in [
        (
            &left_out,
            "Skipped",
            format!(
                "{nobody} Left out by its status page scope: 1 status page outside the status \
                 pages this is limited to; 2 status pages that only show incidents limited to \
                 them."
            ),
            "**Not sent to 1 status page outside the status pages this is limited to:** Site 09.\
             \n\n**Not sent to 2 status pages that only show incidents limited to them:** \
             Site 03, Site 07.",
        ),
        (
            &passed_over,
            "Skipped",
            format!(
                "{nobody} Site 03: not sent, this status page does not show episodes. Site 07: \
                 not sent, this status page does not send notifications to its subscribers."
            ),
            "**Status pages:**\n\n\
             - **Site 03**: not sent, this status page does not show episodes.\n\
             - **Site 07**: not sent, this status page does not send notifications to its \
             subscribers.",
        ),
        (
            &record(Vec::new()),
            "Skipped",
            format!("{nobody} No status page lists what it is about."),
            "",
        ),
        (
            &unread,
            "Skipped",
            "Not sent to any subscriber. Site 03: nothing sent, no subscriber matched.".to_owned(),
            "**Status pages:**\n\n- **Site 03**: nothing sent, no subscriber matched.",
        ),
        (
            &blocked,
            "Skipped",
            STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE.to_owned(),
            "",
        ),
    ] {
        assert_eq!(record.settlement().status(), status, "{message}");
        assert_eq!(record.status_message(ALL_SENT, true), message);
        assert_eq!(record.markdown().as_str(), markdown);
    }
    // The run before this one told some pages.
    let goes_on = DeliveryRecord {
        goes_on: true,
        ..passed_over
    };
    assert_eq!(goes_on.settlement().status(), "Success");
}

#[test]
fn an_address_that_was_sent_it_through_another_page_is_counted_apart() {
    let mut second = page("Site 07", &[(Channel::Webhook, 1)], &[]);
    let mut third = page("Site 09", &[], &[]);
    for page in [&mut second, &mut third] {
        page.count(Channel::Email, Outcome::AlreadySent);
    }
    for _ in 0..2 {
        second.count(Channel::Sms, Outcome::AlreadySent);
    }
    let first = page("Site 03", &[(Channel::Email, 1), (Channel::Sms, 2)], &[]);
    let record = DeliveryRecord {
        pages: vec![first, second, third],
        is_once_per_address: true,
        ..DeliveryRecord::default()
    };
    let markdown = record.markdown().into_string();
    for line in [
        "- **Site 07**: 1 webhook sent. Not sent again to 1 email address and 2 phone numbers \
         already sent it through another status page.",
        "- **Site 09**: nothing sent. Not sent again to 1 email address already sent it through \
         another status page.",
        "Email and SMS were sent once per address across these status pages",
    ] {
        assert!(markdown.contains(line), "{markdown}");
    }
    assert_eq!(
        record.status_message(ALL_SENT, true),
        format!(
            "{ALL_SENT} Site 03: 1 email, 2 SMS sent. Site 07: 1 webhook sent. Site 09: nothing \
             sent."
        )
    );
}

/// Why the page's own mail server cannot be used, where people read that its emails failed.
#[test]
fn an_own_mail_server_that_cannot_be_used_is_named() {
    let problem = "Project SMTP config from email is not set".to_owned();
    let mut page = PageDelivery::to("Site 03", Some(problem));
    page.count(Channel::Webhook, Outcome::Sent);
    // Of no concern to a page that has nobody to email.
    assert!(!page.fell_short());
    let record = record(vec![page.clone()]);
    assert!(!record.status_message(ALL_SENT, true).contains("SMTP"));

    page.count(Channel::Email, Outcome::Failed);
    let record = DeliveryRecord {
        pages: vec![page],
        ..DeliveryRecord::default()
    };
    let named = "Site 03: 1 webhook sent; 1 email failed. Its own mail server cannot be used: \
                 Project SMTP config from email is not set.";
    let message = record.status_message(ALL_SENT, true);
    assert!(message.contains(named), "{message}");
    let markdown = record.markdown().into_string();
    let named = named.replace("Site 03:", "- **Site 03**:");
    assert!(markdown.contains(&named), "{markdown}");
}

/// A page's name and a subject read as they are written: in the feed no formatting and no link,
/// and in the status message, which is plain text, on one line. A subscriber's own link in a
/// subject is nobody else's to open.
#[test]
fn a_name_and_a_subject_in_the_record_are_plain_words() {
    let name = "*Internal* [ops](https://evil.example)\nEU";
    let mut page = page(name, &[(Channel::Email, 1)], &[]);
    let token = "3e".repeat(32);
    let link =
        format!("https://status.acme.com/unsubscribe/c0000000-0000-4000-8000-000000000001-{token}");
    page.note_subject(&format!("Line one\nLine _two_ <b> {link}"));
    let record = record(vec![page]);
    let markdown = record.markdown().into_string();
    assert_eq!(markdown.lines().count(), 3, "{markdown}");
    assert!(markdown.contains("\\*Internal\\* \\[ops\\]"), "{markdown}");
    assert!(
        markdown.contains("Line one Line \\_two\\_ \\<b"),
        "{markdown}"
    );
    assert!(!markdown.contains(&token), "{markdown}");
    assert_eq!(
        record.status_message("Sent.", true),
        "Sent. *Internal* [ops](https://evil.example) EU: 1 email sent."
    );
}

#[test]
fn a_long_list_of_pages_is_cut_short() {
    let names: Vec<String> = (1..=30).map(|number| format!("Site {number}")).collect();
    let failed = |name: &String| page(name, &[], &[(Channel::Sms, 1)]);
    let record = DeliveryRecord {
        pages: names.iter().map(failed).collect(),
        left_out: LeftOutPages {
            only_shows_scoped: names.clone(),
            ..LeftOutPages::default()
        },
        ..DeliveryRecord::default()
    };
    let message = record.status_message(ALL_SENT, true);
    for part in [
        "Site 25: nothing sent; 1 SMS failed. And 5 more status pages. Retry",
        "Site 24, Site 25 and 5 more.",
    ] {
        assert!(message.contains(part), "{message}");
    }
    assert!(!message.contains("Site 26"), "{message}");
    let markdown = record.markdown().into_string();
    for part in ["**Not sent to 30 status pages", "Site 25, and 5 more."] {
        assert!(markdown.contains(part), "{markdown}");
    }
}

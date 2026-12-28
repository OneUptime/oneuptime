//! The email that asks somebody on call to finish their notification setup
//! (`OnCallSetupReminderService`). An administrator can only ask: methods and rules are the
//! person's own. So it says what is missing, in the words On-Call Readiness shows the
//! administrator, and links to the page where it is set up.

use super::{PersonReadiness, Status};
use ou_notifications::email_templates::SafeHtml;

/// How many missing things the email lists; the rest are counted.
const MAX_LISTED: usize = 6;

/// One person's email.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SetupReminder {
    pub(crate) subject: String,
    /// HTML: the project's name and the reasons in it are escaped.
    pub(crate) message: SafeHtml,
}

impl PersonReadiness {
    /// Whether they have something to set up (`hasNotificationSetupToFinish`): a project can ask
    /// people who are paged as they like for a phone method besides.
    pub(crate) fn has_setup_to_finish(&self) -> bool {
        self.status != Status::Ready || self.is_missing_phone_method
    }
}

impl SetupReminder {
    /// The email to `person` about the project `project_id`, named `project`, whose dashboard is
    /// at `dashboard` (`https://oneuptime.example.com/dashboard`).
    pub(crate) fn to(
        person: &PersonReadiness,
        (project_id, project): (&str, &str),
        dashboard: &str,
    ) -> Self {
        let project = match project.trim() {
            "" => "your project",
            name => name,
        };
        let subject = if person.status == Status::NotReachable {
            format!("Action needed: nothing can page you in {project}")
        } else {
            format!("Finish your on-call notification setup in {project}")
        };

        // What is wrong, said to somebody a policy reaches and to somebody none does.
        let (on_call, not_on_call) = match person.status {
            Status::NotReachable => (
                ", and right now there is no way for us to page you. If an incident is routed to you, it reaches nobody and the escalation simply runs down.",
                " Right now there is no way for us to page you at all.",
            ),
            _ if person.has_gaps() => (
                ". We can reach you, but not for everything - some pages have no notification rule of yours that works.",
                " Some pages would have no notification rule of yours that works.",
            ),
            _ if person.has_undelivered_methods() => (
                ". We can reach you, but the last pages we sent to one of your methods were not delivered.",
                " The last pages we sent to one of your methods were not delivered.",
            ),
            _ => (
                ". We can reach you, but this project asks everyone on call to add a phone method.",
                " This project asks everyone on call to add a phone method.",
            ),
        };
        let opening = if person.reached_via.is_empty() {
            SafeHtml::new()
                .lit("You are a member of ")
                .text(project)
                .lit(" and can be added to an on-call rotation at any time.")
                .lit(not_on_call)
        } else {
            SafeHtml::new()
                .lit("You are on an on-call rotation in ")
                .text(project)
                .lit(on_call)
        };

        let mut missing = SafeHtml::new().lit("Here is what is missing:<ul>");
        for reason in person.reasons.iter().take(MAX_LISTED) {
            missing = missing.lit("<li>").text(reason).lit("</li>");
        }
        let more = person.reasons.len().saturating_sub(MAX_LISTED);
        if more > 0 {
            missing = missing
                .lit("<li>")
                .text(&format!("and {more} more, listed in your settings"))
                .lit("</li>");
        }
        missing = missing.lit("</ul>");
        let link = format!(
            "{dashboard}/{project_id}/user-settings/{}",
            page_to_fix(person)
        );
        let only_you = SafeHtml::new()
            .lit("Only you can change this - notification methods and on-call rules live on your own account, so nobody in ")
            .text(project)
            .lit(" can set them up for you: ")
            .link(&link, &link);
        let asked_by = SafeHtml::new()
            .lit("An administrator of ")
            .text(project)
            .lit(
                " asked us to send you this. You will not get another copy for at least 24 hours.",
            );
        Self {
            subject,
            message: SafeHtml::join(&[opening, missing, only_you, asked_by], "<br/><br/>"),
        }
    }
}

/// Which of the person's settings pages mends what is missing first (`getSettingsLink`): their
/// on-call rules, on the tab of the first kind of page no rule of theirs covers, or their
/// notification methods. While nothing reaches them a rule would change nothing.
fn page_to_fix(person: &PersonReadiness) -> &'static str {
    let gap = person
        .coverage
        .iter()
        .find(|cell| person.status != Status::NotReachable && cell.is_gap());
    match gap.map(|cell| cell.rule_type.as_str()) {
        Some("When incident on-call policy is executed") => "on-call-rules",
        Some("When incident episode on-call policy is executed") => {
            "on-call-rules?type=incident-episodes"
        }
        Some("When alert on-call policy is executed") => "on-call-rules?type=alerts",
        Some("When alert episode on-call policy is executed") => {
            "on-call-rules?type=alert-episodes"
        }
        _ => "notification-methods",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::readiness::{assess, ReachedVia, ReadinessFacts, RuleMethod, PAGED_FOR};
    use crate::state::{
        ProjectReadinessSettings, ReadinessCoverageCellRecord, ReadinessMethodRecord,
        UserReadinessProfile,
    };

    const DASHBOARD: &str = "https://oneuptime.example.com/dashboard";

    /// Somebody with one email method, and a rule for each kind of page but `uncovered`.
    fn somebody(is_verified: bool, uncovered: &[&str]) -> ReadinessFacts {
        let coverage = PAGED_FOR.map(|(rule_type, paged_for)| ReadinessCoverageCellRecord {
            rule_type: rule_type.to_string(),
            severity_id: Some("sev-1".to_string()),
            severity_name: Some("Sev <1>".to_string()),
            has_rule: !uncovered.contains(&paged_for),
            is_opt_out: false,
        });
        ReadinessFacts {
            profile: UserReadinessProfile {
                user_id: "ada".to_string(),
                user_name: "Ada".to_string(),
                user_email: "ada@example.com".to_string(),
                methods: vec![ReadinessMethodRecord {
                    method_id: "email".to_string(),
                    method_type: "Email".to_string(),
                    masked_identifier: "a•••@example.com".to_string(),
                    is_verified,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                }],
                coverage: coverage.to_vec(),
                ..UserReadinessProfile::default()
            },
            ..ReadinessFacts::default()
        }
    }

    fn readiness(facts: &ReadinessFacts, reached_via: Vec<ReachedVia>) -> PersonReadiness {
        let settings = ProjectReadinessSettings::default();
        assess(facts, &settings, reached_via, Vec::new())
    }

    fn to(person: &PersonReadiness) -> SetupReminder {
        SetupReminder::to(person, ("p1", "Project <X>"), DASHBOARD)
    }

    #[test]
    fn somebody_nothing_reaches_is_told_so_and_what_is_missing() {
        let facts = somebody(false, &["incidents", "alerts"]);
        let link = "https://oneuptime.example.com/dashboard/p1/user-settings/notification-methods";
        let what = format!("<br/><br/>Here is what is missing:<ul><li>No verified notification method - cannot be paged</li><li>Added Email but never verified - unverified methods are never used</li></ul><br/><br/>Only you can change this - notification methods and on-call rules live on your own account, so nobody in Project &lt;X&gt; can set them up for you: <a href=\"{link}\">{link}</a><br/><br/>An administrator of Project &lt;X&gt; asked us to send you this. You will not get another copy for at least 24 hours.");
        let on_rotation = to(&readiness(&facts, vec![ReachedVia::Schedule]));
        // The email's template escapes the subject.
        assert_eq!(
            on_rotation.subject,
            "Action needed: nothing can page you in Project <X>"
        );
        assert_eq!(
            on_rotation.message,
            format!("You are on an on-call rotation in Project &lt;X&gt;, and right now there is no way for us to page you. If an incident is routed to you, it reaches nobody and the escalation simply runs down.{what}")
        );
        assert_eq!(
            to(&readiness(&facts, Vec::new())).message,
            format!("You are a member of Project &lt;X&gt; and can be added to an on-call rotation at any time. Right now there is no way for us to page you at all.{what}")
        );
    }

    #[test]
    fn a_missing_rule_links_to_the_tab_it_belongs_on() {
        for (paged_for, page) in [
            ("incidents", "on-call-rules"),
            ("incident episodes", "on-call-rules?type=incident-episodes"),
            ("alerts", "on-call-rules?type=alerts"),
            ("alert episodes", "on-call-rules?type=alert-episodes"),
        ] {
            let person = readiness(&somebody(true, &[paged_for]), vec![ReachedVia::Direct]);
            assert!(person.has_setup_to_finish());
            let email = to(&person);
            assert_eq!(
                email.subject,
                "Finish your on-call notification setup in Project <X>"
            );
            for said in [
                "You are on an on-call rotation in Project &lt;X&gt;. We can reach you, but not for everything - some pages have no notification rule of yours that works.<br/>".to_string(),
                format!("<ul><li>No rules for Sev &lt;1&gt; {paged_for} - pages fall back to Email</li></ul>"),
                format!("\">{DASHBOARD}/p1/user-settings/{page}</a>"),
            ] {
                assert!(email.message.contains(&said), "{said} is not in {}", email.message);
            }
        }
    }

    #[test]
    fn rules_by_a_channel_that_is_off_are_told_with_who_turns_it_on() {
        let mut facts = somebody(true, &[]);
        let mut number = facts.profile.methods[0].clone();
        number.method_id = "number".to_string();
        number.method_type = "SMS".to_string();
        facts.profile.methods.push(number);
        // They opted out of some of these pages too, which counts for less than a rule.
        for cell in &mut facts.profile.coverage {
            cell.is_opt_out = cell.rule_type == PAGED_FOR[0].0;
            let of_cell = (cell.rule_type.clone(), "sev-1".to_string());
            let by_sms = RuleMethod {
                channel: "SMS",
                method_id: "number".to_string(),
            };
            facts.rule_methods.insert(of_cell, vec![by_sms]);
        }
        assert!(!readiness(&facts, Vec::new()).has_setup_to_finish());

        let settings = ProjectReadinessSettings {
            enable_sms_notifications: false,
            ..ProjectReadinessSettings::default()
        };
        let person = assess(&facts, &settings, vec![ReachedVia::Direct], Vec::new());
        assert_eq!(person.status, Status::PartiallyReady);
        let message = to(&person).message;
        for said in [
            "some pages have no notification rule of yours that works.<br/>",
            "<ul><li>This project has SMS switched off - a Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings &gt; Notifications &gt; Notification Channels</li>",
            "<li>Every rule for Sev &lt;1&gt; incidents goes to SMS, which is switched off - pages fall back to Email</li>",
            "<li>Every rule for Sev &lt;1&gt; alert episodes goes to SMS, which is switched off - pages fall back to Email</li></ul>",
            "/user-settings/on-call-rules</a>",
        ] {
            assert!(message.contains(said), "{said} is not in {message}");
        }

        // A rule by a method that works beside it covers the severity.
        for methods in facts.rule_methods.values_mut() {
            methods.push(RuleMethod {
                channel: "Email",
                method_id: "email".to_string(),
            });
        }
        let ready = assess(&facts, &settings, Vec::new(), Vec::new());
        assert_eq!(ready.status, Status::Ready);
    }

    #[test]
    fn nobody_is_told_that_rules_are_missing_when_they_are_not() {
        let mut facts = somebody(true, &[]);
        let ready = readiness(&facts, vec![ReachedVia::Team]);
        assert!(!ready.has_setup_to_finish());

        let settings = ProjectReadinessSettings {
            require_phone_method_for_on_call: true,
            ..ProjectReadinessSettings::default()
        };
        let without_phone = assess(&facts, &settings, vec![ReachedVia::Team], Vec::new());
        assert!(without_phone.has_setup_to_finish());
        facts
            .undelivered
            .insert("email".to_string(), vec!["5.1.1".to_string()]);
        facts.profile.methods.push(ReadinessMethodRecord {
            method_id: "push".to_string(),
            method_type: "Push".to_string(),
            ..facts.profile.methods[0].clone()
        });
        let undelivered = readiness(&facts, vec![ReachedVia::Team]);
        for (person, said) in [
            (without_phone, "Project &lt;X&gt;. We can reach you, but this project asks everyone on call to add a phone method.<br/>"),
            (undelivered, "Project &lt;X&gt;. We can reach you, but the last pages we sent to one of your methods were not delivered.<br/>"),
        ] {
            let message = to(&person).message;
            assert!(message.contains(said), "{said} is not in {message}");
            assert!(message.contains("/user-settings/notification-methods\""), "{message}");
        }
    }

    #[test]
    fn a_long_list_is_cut_and_counted() {
        let mut person = readiness(&somebody(false, &[]), Vec::new());
        person.reasons = (1..=8).map(|at| format!("Reason {at}")).collect();
        let message = to(&person).message;
        assert!(
            message.contains("<li>Reason 6</li><li>and 2 more, listed in your settings</li></ul>")
        );
        person.reasons.truncate(6);
        assert!(to(&person).message.contains("<li>Reason 6</li></ul>"));
    }
}

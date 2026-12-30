//! The weekly "who is on call and still cannot be paged?" email to a project's owners
//! (`OnCallDutyPolicy:WeeklyReadinessDigest`). Everything else that shows readiness waits to be
//! looked at; somebody who cannot be paged is otherwise found the night they are.
//!
//! A week with nothing wrong is a week with no email: one that mostly says all is well is
//! filtered away by the week it does not.
//!
//! The weekly job looks at each project, and writes down which ones' owners are to be emailed. A
//! job of its own for each ([`EMAIL_WEEKLY_READINESS`]) emails them what is so by then, and tries
//! again whoever it could not.

use super::{summary, PersonReadiness, ReadinessSummary, Status};
use crate::pg::PgOnCallStore;
use crate::state::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Days, NaiveDate, Utc};
use ou_db_pg::project_people::owners;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::SafeHtml;
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{DomainExecutorRegistry, JobDomain};
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::failed;
use ou_workers::owed_notices::{register_notice, simple_message, Notice, Telling};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// The weekly job's name.
pub const WEEKLY_READINESS_DIGEST: &str = "OnCallDutyPolicy:WeeklyReadinessDigest";

/// The job that emails the owners of one project.
pub const EMAIL_WEEKLY_READINESS: &str = "OnCallDutyPolicy:EmailWeeklyReadiness";

/// How many people each section names; the rest are counted. Twenty names and "180 more" say
/// that the problem is not one person's, where two hundred say nothing.
const MAX_LISTED: usize = 20;

/// One project's email.
#[derive(Debug, PartialEq, Eq)]
struct Digest {
    subject: String,
    /// HTML: every name in it is escaped.
    message: SafeHtml,
}

/// The owners of a project are to be emailed whom of its on-call people nobody can page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WeeklyReadinessNotice {
    project_id: Uuid,
}

#[async_trait]
impl Notice for WeeklyReadinessNotice {
    const JOB: &'static str = EMAIL_WEEKLY_READINESS;
    const DOMAIN: JobDomain = JobDomain::OnCallDuty;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let project_id = self.project_id;
        let project = sqlx::query_scalar::<_, String>(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        );
        let project = project.bind(project_id).fetch_optional(&deps.pool).await;
        let Some(name) = project.map_err(failed)? else {
            return Ok(());
        };
        let readiness = readiness_of(deps, project_id, Utc::now()).await;
        let readiness = readiness.map_err(failed)?;
        let page = format!("/{project_id}/on-call-duty/readiness");
        let link = DashboardUrl::from_env(&deps.env).add_route(&page);
        let Some(Digest { subject, message }) = digest_of(&readiness, &name, &link) else {
            return Ok(());
        };
        let owners = owners(&deps.service, project_id).await.map_err(failed)?;
        if owners.is_empty() {
            // The last warning about people nobody can page would itself reach nobody.
            tracing::error!(
                %project_id,
                "{WEEKLY_READINESS_DIGEST}: {} people on call cannot be paged and {} have gaps, and no team of the project holds the Project Owner permission, so there is nobody to send the digest to",
                readiness.count(Status::NotReachable),
                readiness.count(Status::PartiallyReady),
            );
            return Ok(());
        }
        let email = simple_message(&subject, &message);
        telling.email_people(project_id, owners, &email).await;
        Ok(())
    }
}

/// Registers the job that emails the owners of a project.
pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_notice::<WeeklyReadinessNotice>(registry, deps);
}

/// Writes down, for each project whose on-call people cannot all be paged as its policies assume,
/// that its owners are to be emailed this week. A project that could not be looked at, or that the
/// deadline left no time for, is looked at by the job that emails them. Returns how many projects
/// that are.
pub async fn run_weekly_readiness_digest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, DomainError> {
    let projects: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT p."_id" FROM "Project" p
           WHERE p."deletedAt" IS NULL
             AND EXISTS (SELECT 1 FROM "OnCallDutyPolicy" o
                         WHERE o."projectId" = p."_id" AND o."deletedAt" IS NULL)"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(unavailable)?;
    let week = week_of(now);
    let (mut count, mut not_written) = (0, None);
    for project_id in projects {
        let is_owed = deadline.has_passed()
            || match readiness_of(deps, project_id, now).await {
                Ok(readiness) => has_somebody_to_name(&readiness),
                Err(error) => {
                    tracing::warn!(%project_id, %error, "{WEEKLY_READINESS_DIGEST}: a project could not be looked at yet");
                    one_failed("projects", &error);
                    true
                }
            };
        if !is_owed {
            continue;
        }
        // Of this week: when the job runs again, nobody is emailed twice.
        let name = format!("weekly-readiness:{project_id}:{week}");
        let owed = WeeklyReadinessNotice { project_id }.owed(name);
        match owed.write_down(&deps.pool).await {
            Ok(()) => count += 1,
            Err(error) => not_written = Some(error),
        }
    }
    not_written.map_or(Ok(count), |error| Err(unavailable(error)))
}

/// The Sunday that `now`'s week began on, as the job runs on Sundays.
fn week_of(now: DateTime<Utc>) -> NaiveDate {
    let today = now.date_naive();
    let days = Days::new(u64::from(today.weekday().num_days_from_sunday()));
    today.checked_sub_days(days).unwrap_or(today)
}

/// The readiness of everybody the policies of a project can page.
async fn readiness_of(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<ReadinessSummary, DomainError> {
    let secret = deps.env.encryption_secret().unwrap_or_default();
    let previous = deps.env.previous_encryption_secret();
    // Who cannot be paged counts a custom channel only while custom channels are active.
    let store = PgOnCallStore::for_server(
        deps.pool.clone(),
        secret,
        previous,
        Arc::clone(&deps.milestones),
    )
    .with_enterprise_features(Arc::clone(&deps.enterprise_features));
    summary(&store, &project_id.to_string(), None, now).await
}

/// Whether somebody is not paged as they asked to be.
fn has_somebody_to_name(readiness: &ReadinessSummary) -> bool {
    let named = [Status::NotReachable, Status::PartiallyReady];
    named.iter().any(|status| readiness.count(*status) > 0)
}

/// The email about a project's on-call people (`buildProjectDigest`), or `None` when every one
/// of them is paged as they asked to be.
fn digest_of(summary: &ReadinessSummary, project: &str, link: &str) -> Option<Digest> {
    if !has_somebody_to_name(summary) {
        return None;
    }
    let project = match project.trim() {
        "" => "your project",
        name => name,
    };
    let of = |status: Status| {
        let people = summary.people.iter();
        people.filter(move |person| person.status == status)
    };
    let not_reachable: Vec<&PersonReadiness> = of(Status::NotReachable).collect();
    // A sentence about rules would be false of somebody whose only trouble is that their last
    // pages did not arrive: they have a section of their own.
    let (not_delivered, with_gaps): (Vec<_>, Vec<_>) = of(Status::PartiallyReady)
        .partition(|person| !person.has_gaps() && person.has_undelivered_methods());

    let gaps_mean = if summary.is_fallback_enabled {
        "These people have no notification rule that works for some of what could page them. Those pages fall back to whatever they have verified, which ignores everything they configured about how and when they want to be reached."
    } else {
        "This project has the on-call notification fallback switched OFF, so a page that no rule can send is not delivered on another channel - it is dropped. For these people, the gaps below are silent pages."
    };
    let sections = [
        (
            "Cannot be paged at all",
            "Nothing reaches these people. If one of them is the only responder on an escalation level, a page that gets that far reaches nobody.",
            &not_reachable,
        ),
        ("Reachable, but with gaps", gaps_mean, &with_gaps),
        (
            "Reachable, but their last pages were not delivered",
            "The last pages sent to one of their methods were not delivered, for a reason that is theirs: the number may have changed hands, the phone may be off, or they replied STOP. Pages are still sent there and may never arrive; their other methods still reach them.",
            &not_delivered,
        ),
    ];
    let mut parts = vec![SafeHtml::new()
        .lit("This is the weekly on-call readiness check for ")
        .text(project)
        .lit(". It lists people who are on an on-call policy and cannot be paged the way the policy assumes. You only get this email when there is something in it - a week with nothing wrong is a week with no email.")];
    parts.extend(
        sections
            .iter()
            .filter(|(.., people)| !people.is_empty())
            .map(|(title, meaning, people)| {
                let count = people.len();
                SafeHtml::new()
                    .lit("<b>")
                    .lit(title)
                    .lit(" (")
                    .text(&count.to_string())
                    .lit(")</b><br/>")
                    .lit(meaning)
                    .lit("<br/>")
                    .push(&list(people))
            }),
    );
    parts.push(
        SafeHtml::new()
            .lit("The full picture, per person and per severity, is on the readiness page: ")
            .link(link, link),
    );

    let responders = |count: usize| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} on-call responder{plural}")
    };
    let subject = if !not_reachable.is_empty() {
        format!(
            "[Action Required] {} in {project} cannot be paged",
            responders(not_reachable.len())
        )
    } else if !with_gaps.is_empty() {
        let have = if with_gaps.len() == 1 { "has" } else { "have" };
        format!(
            "{} in {project} {have} gaps in their notification rules",
            responders(with_gaps.len())
        )
    } else {
        format!(
            "The last pages to {} in {project} were not delivered",
            responders(not_delivered.len())
        )
    };
    Some(Digest {
        subject,
        message: SafeHtml::join(&parts, "<br/><br/>"),
    })
}

/// One line a person: who they are, and what is missing in the words readiness says it in.
fn list(people: &[&PersonReadiness]) -> SafeHtml {
    let mut lines: Vec<SafeHtml> = people
        .iter()
        .take(MAX_LISTED)
        .map(|person| {
            let mut line = SafeHtml::new()
                .lit("&bull; <b>")
                .text(&person.user_name)
                .lit("</b>");
            if !person.user_email.is_empty() {
                line = line.lit(" (").text(&person.user_email).lit(")");
            }
            if !person.reasons.is_empty() {
                line = line.lit(" &mdash; ").text(&person.reasons.join("; "));
            }
            line
        })
        .collect();
    if let Some(others) = people
        .len()
        .checked_sub(MAX_LISTED)
        .filter(|left| *left > 0)
    {
        lines.push(SafeHtml::new().lit("&bull; ").text(&format!(
            "…and {others} more. The readiness page lists all of them."
        )));
    }
    SafeHtml::join(&lines, "<br/>")
}

fn unavailable(error: sqlx::Error) -> DomainError {
    tracing::error!(%error, "{WEEKLY_READINESS_DIGEST}: the database could not be read");
    DomainError::ServiceUnavailable(
        "Your request could not be completed right now. Please try again in a few minutes."
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::readiness::{assess, ReadinessFacts, Standing};
    use crate::state::{
        ProjectReadinessSettings, ReadinessCoverageCellRecord, ReadinessMethodRecord,
        UserReadinessProfile,
    };

    /// A person with a verified email, whose critical incidents a rule covers, or not.
    fn person(name: &str, is_covered: bool) -> ReadinessFacts {
        ReadinessFacts {
            profile: UserReadinessProfile {
                user_id: name.to_lowercase(),
                user_name: name.to_string(),
                user_email: format!("{}@example.com", name.to_lowercase()),
                methods: vec![ReadinessMethodRecord {
                    method_id: "email".to_string(),
                    method_type: "Email".to_string(),
                    masked_identifier: "a•••@example.com".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                }],
                coverage: vec![ReadinessCoverageCellRecord {
                    rule_type: "When incident on-call policy is executed".to_string(),
                    severity_id: Some("critical".to_string()),
                    severity_name: Some("Critical".to_string()),
                    has_rule: is_covered,
                    is_opt_out: false,
                }],
                ..UserReadinessProfile::default()
            },
            ..ReadinessFacts::default()
        }
    }

    fn summary_of(people: &[ReadinessFacts]) -> ReadinessSummary {
        let settings = ProjectReadinessSettings::default();
        ReadinessSummary {
            project_id: "acme".to_string(),
            on_call_duty_policy_id: None,
            is_fallback_enabled: true,
            people: people
                .iter()
                .map(|facts| assess(facts, &settings, Vec::new(), Vec::new()))
                .collect(),
        }
    }

    fn email(people: &[ReadinessFacts]) -> Option<Digest> {
        digest_of(&summary_of(people), "Acme & Co", "https://one/readiness")
    }

    #[test]
    fn nothing_is_said_of_people_who_are_all_paged_as_they_asked() {
        assert_eq!(email(&[]), None);
        assert_eq!(email(&[person("Ada", true)]), None);
    }

    #[test]
    fn each_section_names_its_people_and_what_is_missing() {
        let mut gone = person("<b>Grace</b>", true);
        gone.standing = Standing::NotAMember;
        let mut off = person("Linus", true);
        off.profile.methods.push(ReadinessMethodRecord {
            method_id: "sms".to_string(),
            method_type: "SMS".to_string(),
            masked_identifier: "+1 ••• ••• 4821".to_string(),
            ..off.profile.methods[0].clone()
        });
        off.undelivered
            .insert("sms".to_string(), vec!["30003".to_string()]);
        let people = [gone, off.clone(), person("Ada", false), person("Bo", true)];
        let Digest { subject, message } = email(&people).unwrap_or(Digest {
            subject: String::new(),
            message: SafeHtml::new(),
        });
        assert_eq!(
            subject,
            "[Action Required] 1 on-call responder in Acme & Co cannot be paged"
        );
        for said in [
            "check for Acme &amp; Co.",
            "<b>Cannot be paged at all (1)</b>",
            "&bull; <b>&lt;b&gt;Grace&lt;/b&gt;</b> (&lt;b&gt;grace&lt;/b&gt;@example.com) &mdash; No longer a member of this project - cannot be paged; Remove them",
            "<b>Reachable, but with gaps (1)</b>",
            "<b>Ada</b> (ada@example.com) &mdash; No rules for Critical incidents - pages fall back to Email",
            "<b>Reachable, but their last pages were not delivered (1)</b>",
            "<b>Linus</b> (linus@example.com) &mdash; The last 3 SMS to +1 ••• ••• 4821 were not delivered (Twilio error 30003: The phone is off or out of reach)",
            "<a href=\"https://one/readiness\">https://one/readiness</a>",
        ] {
            assert!(message.contains(said), "{said} is not in {message}");
        }
        assert!(!message.contains("<b>Bo</b>"), "{message}");
        let subject = email(&[off]).map(|digest| digest.subject);
        assert_eq!(
            subject.as_deref(),
            Some("The last pages to 1 on-call responder in Acme & Co were not delivered")
        );
    }

    #[test]
    fn a_long_list_is_cut_and_counted() {
        let people: Vec<_> = (0..23).map(|at| person(&format!("P{at}"), false)).collect();
        let digest = email(&people);
        let message = digest.as_ref().map_or("", |digest| digest.message.as_str());
        assert_eq!(message.matches("&bull; <b>").count(), MAX_LISTED);
        assert!(message.contains("…and 3 more."), "{message}");
        assert_eq!(
            digest.as_ref().map(|digest| digest.subject.as_str()),
            Some("23 on-call responders in Acme & Co have gaps in their notification rules")
        );
        let err = unavailable(sqlx::Error::RowNotFound);
        assert!(matches!(err, DomainError::ServiceUnavailable(_)));
    }

    #[test]
    fn a_week_is_the_same_from_sunday_to_saturday() -> Result<(), chrono::ParseError> {
        for (at, week) in [
            ("2026-12-20T00:00:03Z", "2026-12-20"),
            ("2026-12-21T09:00:00Z", "2026-12-20"),
            ("2026-12-26T23:59:59Z", "2026-12-20"),
            ("2026-12-27T00:00:00Z", "2026-12-27"),
        ] {
            assert_eq!(week_of(at.parse()?).to_string(), week);
        }
        Ok(())
    }
}

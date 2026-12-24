//! The weekly "who is on call and still cannot be paged?" email to a project's owners
//! (`OnCallDutyPolicy:WeeklyReadinessDigest`). Everything else that shows readiness waits to be
//! looked at; somebody who cannot be paged is otherwise found the night they are.
//!
//! A week with nothing wrong is a week with no email: one that mostly says all is well is
//! filtered away by the week it does not.

use super::{summary, PersonReadiness, ReadinessSummary, Status};
use crate::state::{DomainError, OnCallStore};
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_config::escape::escape_html;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::owner_notifications::resolve_project_owner_user_ids;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use serde_json::{json, Map};
use sqlx::PgPool;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// The job's name.
pub const WEEKLY_READINESS_DIGEST: &str = "OnCallDutyPolicy:WeeklyReadinessDigest";

/// How many people each section names; the rest are counted. Twenty names and "180 more" say
/// that the problem is not one person's, where two hundred say nothing.
const MAX_LISTED: usize = 20;

/// What the job works with.
pub struct DigestDeps {
    /// The primary database.
    pub pool: PgPool,
    /// What readiness is read from.
    pub store: Arc<dyn OnCallStore>,
    /// Where the job keeps its place between runs.
    pub cache: Arc<dyn CacheBackend>,
    /// What the emails go out by.
    pub mail: Arc<MailService>,
    /// Where the email's link leads.
    pub dashboard_url: DashboardUrl,
}

impl fmt::Debug for DigestDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DigestDeps")
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

/// One project's email.
#[derive(Debug, PartialEq, Eq)]
struct Digest {
    subject: String,
    /// HTML: every name in it is escaped.
    message: String,
}

/// Emails the owners of each project whose on-call people cannot all be paged as its policies
/// assume, a project at a time; the next run goes on with those this one's deadline left.
/// Returns how many emails went out. One project failing does not stop the others.
pub async fn run_weekly_readiness_digest(
    deps: &DigestDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, DomainError> {
    let projects: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT p."_id", p."name" FROM "Project" p
           WHERE p."deletedAt" IS NULL
             AND EXISTS (SELECT 1 FROM "OnCallDutyPolicy" o
                         WHERE o."projectId" = p."_id" AND o."deletedAt" IS NULL)"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(unavailable)?;
    let total = projects.len();
    let cursor = read_cursor(deps.cache.as_ref(), WEEKLY_READINESS_DIGEST).await;
    let projects = order_for_rotation(
        projects,
        |(project_id, _)| Some(project_id.to_string()),
        cursor.as_deref(),
    );
    let mut run = RotationRun::new(deps.cache.as_ref(), WEEKLY_READINESS_DIGEST);
    let mut sent = 0;
    for (key, (project_id, name)) in projects {
        if !run.begin(&key, deadline).await {
            break;
        }
        match send_project_digest(deps, project_id, &name, now).await {
            Ok(emails) => sent += emails,
            Err(error) => {
                tracing::error!(%project_id, %error, "{WEEKLY_READINESS_DIGEST}: the digest of a project could not be made or sent");
            }
        }
    }
    run.finish(total);
    Ok(sent)
}

async fn send_project_digest(
    deps: &DigestDeps,
    project_id: Uuid,
    name: &str,
    now: DateTime<Utc>,
) -> Result<u64, DomainError> {
    let project = project_id.to_string();
    let summary = summary(deps.store.as_ref(), &project, None, now).await?;
    let link = deps
        .dashboard_url
        .add_route(&format!("/{project}/on-call-duty/readiness"));
    let Some(digest) = digest_of(&summary, name, &link) else {
        return Ok(0);
    };
    let owners = resolve_project_owner_user_ids(&deps.pool, project_id)
        .await
        .map_err(unavailable)?;
    let owners: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "email" FROM "User"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND BTRIM("email") <> ''"#,
    )
    .bind(&owners)
    .fetch_all(&deps.pool)
    .await
    .map_err(unavailable)?;
    if owners.is_empty() {
        // The last warning about people nobody can page would itself reach nobody.
        tracing::error!(
            %project_id,
            "{WEEKLY_READINESS_DIGEST}: {} people on call cannot be paged and {} have gaps, and no team of the project holds the Project Owner permission, so there is nobody to send the digest to",
            summary.count(Status::NotReachable),
            summary.count(Status::PartiallyReady),
        );
        return Ok(0);
    }
    let mut sent = 0;
    for (user_id, email) in owners {
        let options = EmailSendOptions {
            project_id: Some(project.clone()),
            about: EmailAbout {
                user_id: Some(user_id.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        match deps.mail.send(&digest.email_to(email), &options).await {
            Ok(_) => sent += 1,
            Err(error) => tracing::error!(
                %project_id,
                %error,
                "{WEEKLY_READINESS_DIGEST}: the digest could not be emailed to an owner"
            ),
        }
    }
    Ok(sent)
}

impl Digest {
    fn email_to(&self, to_email: String) -> OutgoingEmail {
        let vars: Map<_, _> = [("subject", &self.subject), ("message", &self.message)]
            .into_iter()
            .map(|(name, value)| (name.to_string(), json!(value)))
            .collect();
        OutgoingEmail {
            to_email,
            envelope: EmailEnvelope {
                subject: self.subject.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        }
    }
}

/// The email about a project's on-call people (`buildProjectDigest`), or `None` when every one
/// of them is paged as they asked to be.
fn digest_of(summary: &ReadinessSummary, project: &str, link: &str) -> Option<Digest> {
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
    if not_reachable.is_empty() && with_gaps.is_empty() && not_delivered.is_empty() {
        return None;
    }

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
    let link = escape_html(link);
    let mut parts = vec![format!(
        "This is the weekly on-call readiness check for {}. It lists people who are on an on-call policy and cannot be paged the way the policy assumes. You only get this email when there is something in it - a week with nothing wrong is a week with no email.",
        escape_html(project)
    )];
    parts.extend(
        sections
            .iter()
            .filter(|(.., people)| !people.is_empty())
            .map(|(title, meaning, people)| {
                let count = people.len();
                format!(
                    "<b>{title} ({count})</b><br/>{meaning}<br/>{}",
                    list(people)
                )
            }),
    );
    parts.push(format!(
        "The full picture, per person and per severity, is on the readiness page: <a href=\"{link}\">{link}</a>"
    ));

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
        message: parts.join("<br/><br/>"),
    })
}

/// One line a person: who they are, and what is missing in the words readiness says it in.
fn list(people: &[&PersonReadiness]) -> String {
    let mut lines: Vec<String> = people
        .iter()
        .take(MAX_LISTED)
        .map(|person| {
            let mut line = format!("&bull; <b>{}</b>", escape_html(&person.user_name));
            if !person.user_email.is_empty() {
                line.push_str(&format!(" ({})", escape_html(&person.user_email)));
            }
            if !person.reasons.is_empty() {
                let reasons = escape_html(&person.reasons.join("; "));
                line.push_str(&format!(" &mdash; {reasons}"));
            }
            line
        })
        .collect();
    if let Some(others) = people
        .len()
        .checked_sub(MAX_LISTED)
        .filter(|left| *left > 0)
    {
        lines.push(format!(
            "&bull; …and {others} more. The readiness page lists all of them."
        ));
    }
    lines.join("<br/>")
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
            message: String::new(),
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
}

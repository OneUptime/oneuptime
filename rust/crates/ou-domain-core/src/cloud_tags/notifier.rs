//! Telling people about a new resource without a required tag (Node's `CloudTagNotifier`).
//!
//! Who is told, per resource: who created it, when its account's change log names a member of
//! the project; its owners - the users and the members of the teams that own it; with nobody of
//! those, the project's owners, so someone answers for a resource nobody owns. Each only when
//! they may read the project's cloud resources: an email names the resource, its account and
//! its tags. Emails are English, as every owner email is; one an hour lists everything new for
//! its reader, or - a project's choice - one for each resource.
//!
//! An alert, when the project asks for one: one for each account a run found new resources in,
//! to the on-call policies it names, at its severity (the project's least severe when it names
//! none), never twice for one account and hour (its fingerprint).

use super::catalog::{provider_label, type_display_name};
use super::rules::{rules_for_account, Problem, Rule};
use super::suggestions::Missing;
use crate::cloud_budgets::alerts::{create_alert, open_alert, severity_id, NewAlert};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_pg::find_table;
use ou_markdown::safe_html_escape;
use ou_model_hooks::cloud_cost_report::{holds_any_of, is_project_member};
use ou_model_hooks::js;
use ou_model_hooks::required_tags::normalize_cloud_tag_key;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The most resources one email lists; the rest are on Cloud > Tags
/// (`CLOUD_TAG_EMAIL_MAX_RESOURCES`).
pub const EMAIL_MAX_RESOURCES: usize = 25;

/// The most rows of a read with no other bound (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

/// `NO_BREAK_SPACE`.
const NO_BREAK_SPACE: char = '\u{a0}';

/// What the email and the alert say of one resource (`CloudTagNotice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Its finding.
    pub finding_id: Uuid,
    /// Its resource.
    pub resource_id: Uuid,
    /// Its name, else its id in its cloud.
    pub resource_name: String,
    /// Its cloud.
    pub provider: String,
    /// Its type.
    pub resource_type: String,
    /// Its account's `CloudAccount` row.
    pub account_row_id: Option<Uuid>,
    /// Its account's name.
    pub account_name: String,
    /// Who created it, as its change log says.
    pub creator_actor: Option<String>,
    /// The member of the project who created it.
    pub creator_user_id: Option<Uuid>,
    /// What it lacks.
    pub missing: Vec<Missing>,
    /// The code that declares it, when its tags say.
    pub declared_code: Option<String>,
}

/// A person told, with the resources told to them (`CloudTagRecipient`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    /// Their user.
    pub user_id: Uuid,
    /// Their address.
    pub email: String,
    /// What they are told of.
    pub notices: Vec<Notice>,
}

fn count(value: usize, one: &str, other: &str) -> String {
    format!(
        "{value}{NO_BREAK_SPACE}{}",
        if value == 1 { one } else { other }
    )
}

/// `describeCloudTagResource`: what a resource is, in a line - "web-4 (EC2 Instance, AWS
/// account prod)".
pub fn describe_resource(notice: &Notice) -> String {
    let named = type_display_name(&notice.provider, &notice.resource_type);
    let resource_type = if named.is_empty() {
        notice.resource_type.clone()
    } else {
        named
    };
    let place = if notice.account_name.is_empty() {
        provider_label(&notice.provider)
    } else {
        format!(
            "{} account {}",
            provider_label(&notice.provider),
            notice.account_name
        )
    };
    format!("{} ({resource_type}, {place})", notice.resource_name)
}

/// `describeCloudTagMissing`: what a resource lacks, in a line - "team, suggested: payments
/// (from its owner team, Payments); env".
pub fn describe_missing(missing: &[Missing]) -> String {
    missing
        .iter()
        .map(|item| {
            let what = match (&item.problem, &item.value) {
                (Problem::NotAllowed, Some(value)) => {
                    format!("{} (has \"{value}\", which is not allowed)", item.key)
                }
                _ => item.key.clone(),
            };
            match &item.suggestion {
                None => what,
                Some(suggestion) => format!(
                    "{what}, suggested: {} (from {}{})",
                    suggestion.value,
                    suggestion.source.words(),
                    suggestion
                        .detail
                        .as_ref()
                        .map(|detail| format!(", {detail}"))
                        .unwrap_or_default()
                ),
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// `getCloudTagEmailSubject`: the one resource the email names, or how many.
pub fn email_subject(notices: &[Notice]) -> String {
    match notices {
        [only] => format!(
            "A new cloud resource is missing required tags: {}",
            only.resource_name
        ),
        _ => format!(
            "{} missing required tags",
            count(
                notices.len(),
                "new cloud resource is",
                "new cloud resources are"
            )
        ),
    }
}

/// `getCloudTagPurposes`: what each tag the resources lack is for, as the project described
/// it, a line each - the rule each resource's account requires, once for each key and purpose.
pub fn purposes(notices: &[Notice], rules: &[Rule]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for notice in notices {
        let account = notice.account_row_id.map(|id| id.to_string());
        let account_rules = rules_for_account(rules, account.as_deref());
        for item in &notice.missing {
            let rule = account_rules.iter().find(|candidate| {
                normalize_cloud_tag_key(&candidate.key) == normalize_cloud_tag_key(&item.key)
            });
            let purpose = rule
                .and_then(|rule| rule.description.as_deref())
                .map(js::trim)
                .unwrap_or_default();
            let line = format!(
                "{}: {purpose}",
                rule.map_or(item.key.as_str(), |rule| rule.key.as_str())
            );
            if !purpose.is_empty() && !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines
}

/// `getCloudTagEmailHtml`: the email's body, every value escaped.
pub fn email_html(notices: &[Notice], tags_link: Option<&str>, rules: &[Rule]) -> String {
    let shown: Vec<&Notice> = notices.iter().take(EMAIL_MAX_RESOURCES).collect();
    let mut paragraphs = vec![safe_html_escape(if notices.len() == 1 {
        "This cloud resource was created without the tags your project requires. Tag it, or the code that declares it, so what it costs is counted for the right team."
    } else {
        "These cloud resources were created without the tags your project requires. Tag each one, or the code that declares it, so what they cost is counted for the right team."
    })];
    for notice in &shown {
        let mut lines = vec![format!(
            "<b>{}</b>",
            safe_html_escape(&describe_resource(notice))
        )];
        if let Some(actor) = notice
            .creator_actor
            .as_deref()
            .filter(|actor| !actor.is_empty())
        {
            lines.push(safe_html_escape(&format!("Created by {actor}.")));
        }
        lines.push(safe_html_escape(&format!(
            "Missing: {}.",
            describe_missing(&notice.missing)
        )));
        match notice
            .declared_code
            .as_deref()
            .filter(|code| !code.is_empty())
        {
            Some(code) => lines.push(safe_html_escape(&format!(
                "Declared by {code}: add the tags there, or the next deploy takes them off again."
            ))),
            None => {
                for command in notice
                    .missing
                    .iter()
                    .filter_map(|item| item.command.as_deref())
                {
                    lines.push(format!(
                        "{} <code>{}</code>",
                        safe_html_escape("To tag it:"),
                        safe_html_escape(command)
                    ));
                }
            }
        }
        paragraphs.push(lines.join(" <br/> "));
    }
    if notices.len() > shown.len() {
        paragraphs.push(safe_html_escape(&format!(
            "And {}.",
            count(notices.len() - shown.len(), "more", "more")
        )));
    }
    let shown_notices: Vec<Notice> = shown.iter().map(|notice| (*notice).clone()).collect();
    let purposes = purposes(&shown_notices, rules);
    if !purposes.is_empty() {
        let mut lines = vec![safe_html_escape("What the tags are for:")];
        lines.extend(purposes.iter().map(|line| safe_html_escape(line)));
        paragraphs.push(lines.join(" <br/> "));
    }
    if let Some(link) = tags_link {
        let link = safe_html_escape(link);
        paragraphs.push(format!(
            "{} <br/> <a href=\"{link}\">{link}</a>",
            safe_html_escape("Every resource without its tags is on Cloud, Tags:")
        ));
    }
    paragraphs.join(" <br/><br/> ")
}

/// `readOwners`: the users and the members of the teams that own each resource.
async fn read_owners(
    pool: &PgPool,
    project_id: Uuid,
    resource_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<Uuid>>, sqlx::Error> {
    let mut owners: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    if resource_ids.is_empty() {
        return Ok(owners);
    }
    let mut add = |resource: Uuid, user: Uuid| {
        let users = owners.entry(resource).or_default();
        if !users.contains(&user) {
            users.push(user);
        }
    };
    let users: Vec<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "cloudResourceId", "userId" FROM "CloudResourceOwnerUser"
           WHERE "projectId" = $1 AND "cloudResourceId" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(resource_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    for (resource, user) in users {
        if let (Some(resource), Some(user)) = (resource, user) {
            add(resource, user);
        }
    }
    let members: Vec<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT o."cloudResourceId", m."userId"
           FROM "CloudResourceOwnerTeam" o
           JOIN "TeamMember" m ON m."teamId" = o."teamId" AND m."projectId" = $1
                AND m."hasAcceptedInvitation" = TRUE AND m."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."cloudResourceId" = ANY($2) AND o."deletedAt" IS NULL
           ORDER BY o."createdAt" ASC, o."_id" ASC, m."createdAt" ASC, m."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(resource_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    for (resource, user) in members {
        if let (Some(resource), Some(user)) = (resource, user) {
            add(resource, user);
        }
    }
    Ok(owners)
}

/// `readTellable`: the members who may be told - on the project, holding one of `must_hold`
/// (any, with none), and able to read its cloud resources - their addresses by user, in the
/// order the project's members are read.
async fn read_tellable(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: Option<&[Uuid]>,
    must_hold: Option<&[&str]>,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT m."userId", u."email"
           FROM "TeamMember" m
           JOIN "User" u ON u."_id" = m."userId" AND u."deletedAt" IS NULL
           WHERE m."projectId" = $1 AND m."hasAcceptedInvitation" = TRUE AND m."deletedAt" IS NULL
             AND ($2::uuid[] IS NULL OR m."userId" = ANY($2))
           ORDER BY m."createdAt" ASC, m."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let readers: &[&str] = find_table("CloudResource")
        .map(|table| table.read_permissions())
        .unwrap_or_default();
    let project = project_id.to_string();
    let mut tellable: Vec<(Uuid, String)> = Vec::new();
    for row in rows {
        let Some(user_id) = row.try_get::<Option<Uuid>, _>("userId")? else {
            continue;
        };
        let email = row
            .try_get::<Option<String>, _>("email")?
            .map(|email| js::trim(&email).to_string())
            .unwrap_or_default();
        if email.is_empty() || tellable.iter().any(|(seen, _)| *seen == user_id) {
            continue;
        }
        let props = match props_of_person_in_project(pool, &user_id.to_string(), &project).await {
            Ok(props) => props,
            Err(error) => {
                tracing::error!(
                    "CloudTagNotifier: could not read user {user_id}'s permissions in project {project_id}: {error}"
                );
                continue;
            }
        };
        if is_project_member(&props, &project)
            && holds_any_of(&props, &project, readers)
            && must_hold.is_none_or(|must_hold| holds_any_of(&props, &project, must_hold))
        {
            tellable.push((user_id, email));
        }
    }
    Ok(tellable)
}

/// `getRecipients`: who is told of each resource, and what - its creator and owners who may
/// read the project's cloud resources, else the project's owners.
pub async fn recipients(
    pool: &PgPool,
    project_id: Uuid,
    notices: &[Notice],
) -> Result<Vec<Recipient>, sqlx::Error> {
    let resource_ids: Vec<Uuid> = notices.iter().map(|notice| notice.resource_id).collect();
    let owners = read_owners(pool, project_id, &resource_ids).await?;
    let mut wanted: Vec<(Uuid, Vec<Uuid>)> = Vec::with_capacity(notices.len());
    let mut everyone: BTreeSet<Uuid> = BTreeSet::new();
    for notice in notices {
        let mut users = owners.get(&notice.resource_id).cloned().unwrap_or_default();
        if let Some(creator) = notice.creator_user_id {
            if !users.contains(&creator) {
                users.push(creator);
            }
        }
        everyone.extend(users.iter().copied());
        wanted.push((notice.finding_id, users));
    }
    let everyone: Vec<Uuid> = everyone.into_iter().collect();
    let tellable = if everyone.is_empty() {
        Vec::new()
    } else {
        read_tellable(pool, project_id, Some(everyone.as_slice()), None).await?
    };
    let mut project_owners: Option<Vec<(Uuid, String)>> = None;
    let mut by_user: Vec<Recipient> = Vec::new();
    for notice in notices {
        let users: Vec<Uuid> = wanted
            .iter()
            .find(|(finding, _)| *finding == notice.finding_id)
            .map(|(_, users)| users.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|user| tellable.iter().any(|(id, _)| id == user))
            .collect();
        let (users, emails): (Vec<Uuid>, &[(Uuid, String)]) = if users.is_empty() {
            // Nobody who made or owns it can be told: the project's owners are.
            if project_owners.is_none() {
                project_owners = Some(
                    read_tellable(pool, project_id, None, Some(["ProjectOwner"].as_slice()))
                        .await?,
                );
            }
            let owners = project_owners.as_deref().unwrap_or_default();
            (owners.iter().map(|(id, _)| *id).collect(), owners)
        } else {
            (users, &tellable)
        };
        for user in users {
            let Some((_, email)) = emails.iter().find(|(id, _)| *id == user) else {
                continue;
            };
            match by_user
                .iter_mut()
                .find(|recipient| recipient.user_id == user)
            {
                Some(recipient) => recipient.notices.push(notice.clone()),
                None => by_user.push(Recipient {
                    user_id: user,
                    email: email.clone(),
                    notices: vec![notice.clone()],
                }),
            }
        }
    }
    Ok(by_user)
}

/// `getTagsLink`: Cloud > Tags of the project.
pub fn tags_link(dashboard_url: &str, project_id: Uuid) -> String {
    format!(
        "{}/{project_id}/cloud/tags",
        dashboard_url.trim_end_matches('/')
    )
}

/// `email`: each recipient's resources, in one email or - each resource on its own - one email
/// a resource. Returns the emails sent.
pub async fn email(
    mail: &MailService,
    project_id: Uuid,
    recipients: &[Recipient],
    email_each_resource: bool,
    rules: &[Rule],
    tags_link: Option<&str>,
) -> u64 {
    let mut sent = 0;
    for recipient in recipients {
        let batches: Vec<Vec<Notice>> = if email_each_resource {
            recipient
                .notices
                .iter()
                .map(|notice| vec![notice.clone()])
                .collect()
        } else {
            vec![recipient.notices.clone()]
        };
        for notices in batches.iter().filter(|notices| !notices.is_empty()) {
            let subject = email_subject(notices);
            let mut vars = Map::new();
            vars.insert("subject".to_string(), json!(subject));
            vars.insert(
                "message".to_string(),
                json!(email_html(notices, tags_link, rules)),
            );
            let message = OutgoingEmail {
                to_email: recipient.email.clone(),
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                ..OutgoingEmail::default()
            };
            let options = EmailSendOptions {
                project_id: Some(project_id.to_string()),
                about: EmailAbout {
                    user_id: Some(recipient.user_id.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            match mail.send(&message, &options).await {
                Ok(()) => sent += 1,
                Err(error) => tracing::error!(
                    "CloudTagNotifier: could not email user {} of project {project_id}: {error}",
                    recipient.user_id
                ),
            }
        }
    }
    sent
}

/// `getAlertFingerprint`: an account's alert for an hour, never raised twice -
/// `cloud-required-tags:<account>:2026-11-24T10`.
pub fn alert_fingerprint(account_row_id: &str, now: DateTime<Utc>) -> String {
    let hour: String = now
        .to_rfc3339_opts(SecondsFormat::Millis, true)
        .chars()
        .take(13)
        .collect();
    format!("cloud-required-tags:{account_row_id}:{hour}")
}

/// The alert's title and description for one account's notices.
pub fn alert_words(notices: &[Notice]) -> (String, String) {
    let title = match notices {
        [only] => format!(
            "A new cloud resource is missing required tags: {}",
            only.resource_name
        ),
        _ => {
            let account = notices
                .first()
                .map(|notice| notice.account_name.as_str())
                .unwrap_or_default();
            format!(
                "{} missing required tags{}",
                count(
                    notices.len(),
                    "new cloud resource is",
                    "new cloud resources are"
                ),
                if account.is_empty() {
                    String::new()
                } else {
                    format!(" in {account}")
                }
            )
        }
    };
    let description = notices
        .iter()
        .take(EMAIL_MAX_RESOURCES)
        .map(|notice| {
            format!(
                "- {}{}: missing {}.",
                describe_resource(notice),
                notice
                    .creator_actor
                    .as_deref()
                    .filter(|actor| !actor.is_empty())
                    .map(|actor| format!(", created by {actor}"))
                    .unwrap_or_default(),
                describe_missing(&notice.missing)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    (title, description)
}

/// `raiseAlerts`: one alert for each account of these resources, unless one of its
/// fingerprint is open already. Returns the alerts raised.
pub async fn raise_alerts(
    deps: &ExecutorDeps,
    project_id: Uuid,
    notices: &[Notice],
    alert_severity_id: Option<Uuid>,
    on_call_policy_ids: &[Uuid],
    now: DateTime<Utc>,
) -> u64 {
    let mut by_account: Vec<(String, Vec<Notice>)> = Vec::new();
    for notice in notices {
        let key = notice
            .account_row_id
            .map_or_else(|| "none".to_string(), |id| id.to_string());
        match by_account.iter_mut().find(|(seen, _)| *seen == key) {
            Some(entry) => entry.1.push(notice.clone()),
            None => by_account.push((key, vec![notice.clone()])),
        }
    }
    let severity = match severity_id(&deps.pool, project_id, alert_severity_id).await {
        Ok(Some(severity)) => severity,
        Ok(None) => {
            tracing::error!(
                "CloudTagNotifier: project {project_id} has no alert severity, so its alert could not be raised."
            );
            return 0;
        }
        Err(error) => {
            tracing::error!(
                "CloudTagNotifier: the alert severity of project {project_id} could not be read: {error}"
            );
            return 0;
        }
    };
    let mut raised = 0;
    for (account_row_id, notices) in by_account {
        let fingerprint = alert_fingerprint(&account_row_id, now);
        match open_alert(&deps.pool, project_id, &fingerprint).await {
            Ok(Some(_)) => continue,
            Ok(None) => {}
            Err(error) => {
                tracing::error!(
                    "CloudTagNotifier: an alert for project {project_id} could not be raised: {error}"
                );
                continue;
            }
        }
        let (title, description) = alert_words(&notices);
        let alert = NewAlert {
            project_id,
            title,
            description,
            root_cause: None,
            severity_id: severity,
            fingerprint,
            on_call_policy_ids: on_call_policy_ids.to_vec(),
            owner_user_ids: Vec::new(),
            owner_teams_ids: Vec::new(),
            open_stack_cloud_ids: Vec::new(),
            label_ids: Vec::new(),
        };
        match create_alert(deps, &alert).await {
            Ok(_) => raised += 1,
            Err(error) => tracing::error!(
                "CloudTagNotifier: an alert for project {project_id} could not be raised: {error}"
            ),
        }
    }
    raised
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_tags::rules::{Suggestion, SuggestionSource};

    fn notice(name: &str, missing: Vec<Missing>) -> Notice {
        Notice {
            finding_id: Uuid::new_v4(),
            resource_id: Uuid::new_v4(),
            resource_name: name.to_string(),
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_row_id: None,
            account_name: "prod".to_string(),
            creator_actor: Some("alice@example.com".to_string()),
            creator_user_id: None,
            missing,
            declared_code: None,
        }
    }

    fn missing_team() -> Missing {
        Missing {
            key: "team".to_string(),
            problem: Problem::Missing,
            value: None,
            suggestion: Some(Suggestion {
                key: "team".to_string(),
                value: "payments".to_string(),
                source: SuggestionSource::OwnerTeam,
                detail: Some("Payments".to_string()),
                count: None,
            }),
            command: Some(
                "aws resourcegroupstaggingapi tag-resources --tags team=payments".to_string(),
            ),
        }
    }

    #[test]
    fn an_email_names_each_resource_what_it_lacks_and_how_to_tag_it() {
        let env = Missing {
            key: "env".to_string(),
            problem: Problem::NotAllowed,
            value: Some("<qa>".to_string()),
            suggestion: None,
            command: None,
        };
        let one = notice("web-4", vec![missing_team(), env]);
        assert_eq!(
            describe_resource(&one),
            "web-4 (EC2 Instance, AWS account prod)"
        );
        assert_eq!(
            describe_missing(&one.missing),
            "team, suggested: payments (from its owner team, Payments); env (has \"<qa>\", which is not allowed)"
        );
        assert_eq!(
            email_subject(std::slice::from_ref(&one)),
            "A new cloud resource is missing required tags: web-4"
        );
        let rules = vec![Rule {
            id: "1".to_string(),
            key: "Team".to_string(),
            allowed_values: Vec::new(),
            cloud_account_id: None,
            description: Some(" Who pays for it. ".to_string()),
        }];
        let html = email_html(
            std::slice::from_ref(&one),
            Some("https://oneuptime.example.com/dashboard/p/cloud/tags"),
            &rules,
        );
        assert!(
            html.starts_with("This cloud resource was created without the tags"),
            "{html}"
        );
        assert!(
            html.contains("<b>web-4 (EC2 Instance, AWS account prod)</b>"),
            "{html}"
        );
        assert!(html.contains("Created by alice@example.com."), "{html}");
        assert!(html.contains("&quot;&lt;qa&gt;&quot;"), "{html}");
        assert!(html.contains("To tag it: <code>aws resourcegroupstaggingapi tag-resources --tags team=payments</code>"), "{html}");
        assert!(
            html.contains("What the tags are for: <br/> Team: Who pays for it."),
            "{html}"
        );
        assert!(html.ends_with("<a href=\"https://oneuptime.example.com/dashboard/p/cloud/tags\">https://oneuptime.example.com/dashboard/p/cloud/tags</a>"), "{html}");
        let many: Vec<Notice> = (0..27)
            .map(|n| notice(&format!("web-{n}"), vec![missing_team()]))
            .collect();
        assert_eq!(
            email_subject(&many),
            "27\u{a0}new cloud resources are missing required tags"
        );
        let html = email_html(&many, None, &[]);
        assert!(html.contains("And 2\u{a0}more."), "{html}");
        assert!(
            html.starts_with("These cloud resources were created"),
            "{html}"
        );
        let mut declared = notice("stack-1", vec![missing_team()]);
        declared.declared_code = Some("CloudFormation stack \"web\"".to_string());
        let html = email_html(&[declared], None, &[]);
        assert!(
            html.contains("Declared by CloudFormation stack &quot;web&quot;: add the tags there"),
            "{html}"
        );
        assert!(!html.contains("To tag it:"), "{html}");
    }

    #[test]
    fn an_alert_is_known_by_its_account_and_hour() {
        let now = DateTime::parse_from_rfc3339("2026-11-24T10:42:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        assert_eq!(
            alert_fingerprint("acc", now),
            "cloud-required-tags:acc:2026-11-24T10"
        );
        let (title, description) = alert_words(&[
            notice("web-1", vec![missing_team()]),
            notice("web-2", vec![missing_team()]),
        ]);
        assert_eq!(
            title,
            "2\u{a0}new cloud resources are missing required tags in prod"
        );
        assert_eq!(
            description.lines().next(),
            Some("- web-1 (EC2 Instance, AWS account prod), created by alice@example.com: missing team, suggested: payments (from its owner team, Payments).")
        );
        assert_eq!(
            tags_link("https://x/dashboard/", Uuid::nil()),
            format!("https://x/dashboard/{}/cloud/tags", Uuid::nil())
        );
    }
}

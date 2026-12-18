//! The steps that tell people (`SecurityPlaybookActions.emailPeople` and `postToChannel`): an
//! email to the people and teams a step names, and a post in a Slack or Microsoft Teams channel,
//! each with the step's own message - the case's values put in - or else the case's summary.
//!
//! Whoever a step could not email is named on the case as every feed line names people, never by
//! their address, and why is the mail service's own words with every word that holds an address
//! left out (`SecurityPlaybookNotEmailed`).

use super::actions::{said, Outcome, StepContext};
use super::engine::EVENT_NOTIFICATION;
use super::lines::CaseValues;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_domain_platform::security_case_notifications::{
    security_case_summary_markdown, CaseSummary,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{user_text, FEED_NOBODY_NAMED};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::workspace_bot_posts::{BotPost, BotPostResponse, PostBlock};
use ou_workers::executors::workspace_summaries::workspace_bot_posts_of;
use serde_json::{json, Map};
use std::time::Duration;
use uuid::Uuid;

/// How long the mail service is waited on for each email a step sends (`timeoutInMs`).
const EMAIL_TIMEOUT: Duration = Duration::from_secs(20);
/// The template a step's email is written with (`EmailTemplateType.SimpleMessage`).
const SIMPLE_MESSAGE_TEMPLATE: &str = "SimpleMessage.hbs";
/// What a word of a reason that held an address is said as (`ADDRESS_LEFT_OUT`).
pub const ADDRESS_LEFT_OUT: &str = "[address]";

/// A reason with every word that holds an `@` - an address, or what is left of a malformed one -
/// said as [`ADDRESS_LEFT_OUT`], on one line (`withoutAddresses`).
pub fn without_addresses(reason: &str) -> String {
    reason
        .split_whitespace()
        .map(|word| {
            if word.contains('@') {
                ADDRESS_LEFT_OUT
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Why a step did not post in a channel, as its error says it (`describeChannelError`): the
/// workspace's own words, which name the channel when it could not be found, else the channel
/// and then them.
pub fn describe_channel_error(channel_name: &str, error: &str) -> String {
    let channel = channel_name.trim().trim_start_matches('#');
    let error = match error.trim() {
        "" => "The message was not posted.",
        error => error,
    };
    if channel.is_empty() || error.contains(channel) {
        error.to_string()
    } else {
        format!("#{channel}: {error}")
    }
}

/// Someone a step emails.
#[derive(Debug, Clone)]
struct Person {
    id: Uuid,
    email: String,
}

/// The people to email, each address once whatever its case, in the order they were named: a
/// later person of the same address takes the place of the earlier, as a map keeps it.
#[derive(Debug, Default)]
struct People(Vec<(String, Person)>);

impl People {
    fn add(&mut self, person: Person) {
        let key = person.email.to_lowercase();
        match self.0.iter_mut().find(|(known, _)| *known == key) {
            Some(entry) => entry.1 = person,
            None => self.0.push((key, person)),
        }
    }
}

impl StepContext<'_> {
    /// The step's own message with the case's values put in, or the case's summary
    /// (`getMessageMarkdown`).
    pub(super) fn message_markdown(&self, values: &CaseValues) -> MarkdownText {
        let template = self.step.text("message");
        if !template.trim().is_empty() {
            return values.render(template);
        }
        let assignee =
            (values.assignee != super::actions::UNASSIGNED).then_some(values.assignee.as_str());
        security_case_summary_markdown(&CaseSummary {
            number: &values.number,
            title: &values.title,
            url: &values.url,
            priority: &values.priority,
            status: &values.status,
            assignee,
            detection_count: self.case.detection_count,
            entities: &self.case.entities,
            mitre_tactics: &self.case.mitre_tactics,
        })
    }

    /// The users of `ids` who are members of the project, an invitation still pending included,
    /// with an address (`findNamed(User)`).
    async fn members_named(&self, ids: &[String]) -> Result<Vec<Person>, String> {
        let ids: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT account."_id", account."email" FROM "User" account
               WHERE account."_id" = ANY($1) AND account."deletedAt" IS NULL
                 AND EXISTS (SELECT 1 FROM "TeamMember" member
                     WHERE member."projectId" = $2 AND member."userId" = account."_id"
                       AND member."deletedAt" IS NULL)
               ORDER BY array_position($1, account."_id")"#,
        )
        .bind(&ids)
        .bind(self.case.project_id)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("Who the step names could not be read: {error}"))?;
        Ok(people_of(rows))
    }

    /// The people who accepted their invitation to a team of `ids` the project has, each once
    /// (`findNamed(Team)`, `getUsersInTeams` with `acceptedOnly`).
    async fn accepted_members_of_teams(&self, ids: &[String]) -> Result<Vec<Person>, String> {
        let ids: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT account."_id", account."email" FROM "User" account
               JOIN (SELECT member."userId", MIN(member."createdAt") AS "since"
                     FROM "TeamMember" member
                     JOIN "Team" team ON team."_id" = member."teamId"
                     WHERE member."teamId" = ANY($1) AND member."hasAcceptedInvitation" = TRUE
                       AND member."deletedAt" IS NULL
                       AND team."projectId" = $2 AND team."deletedAt" IS NULL
                     GROUP BY member."userId") members ON members."userId" = account."_id"
               WHERE account."deletedAt" IS NULL
               ORDER BY members."since""#,
        )
        .bind(&ids)
        .bind(self.case.project_id)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The teams' members could not be read: {error}"))?;
        Ok(people_of(rows))
    }

    /// "Ana Lee: timeout of 20000ms exceeded", one line for each person, in the order they were
    /// tried (`SecurityPlaybookNotEmailed.describe`).
    async fn describe_not_emailed(&self, failures: &[(Uuid, String)]) -> Vec<String> {
        let project = self.case.project_id.to_string();
        let mut lines = Vec::with_capacity(failures.len());
        for (user_id, reason) in failures {
            let name = user_text(&self.deps.service, &user_id.to_string(), Some(&project))
                .await
                .ok()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| FEED_NOBODY_NAMED.to_string());
            lines.push(format!("{name}: {}", without_addresses(reason)));
        }
        lines
    }

    /// Emails the people and teams the step names the message, each once (`emailPeople`).
    pub(super) async fn email_people(&self) -> Result<Outcome, String> {
        let mut people = People::default();
        for person in self.members_named(&self.step.ids("userIds")).await? {
            people.add(person);
        }
        for person in self
            .accepted_members_of_teams(&self.step.ids("teamIds"))
            .await?
        {
            people.add(person);
        }
        if people.0.is_empty() {
            return Ok(Outcome::failed(
                "Nobody to email: the users and teams this step names are gone or have no members.",
            ));
        }
        let values = self.template_values().await?;
        let html = ou_markdown::render_email_markdown(self.message_markdown(&values).as_str());
        let subject = format!("[{}] {}", values.number, values.title);
        let mail = self.deps.effective_mail_service();
        let mut failures: Vec<(Uuid, String)> = Vec::new();
        for (_, person) in &people.0 {
            let vars = Map::from_iter([
                ("subject".to_string(), json!(subject)),
                ("message".to_string(), json!(html)),
            ]);
            let email = OutgoingEmail {
                to_email: person.email.clone(),
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some(SIMPLE_MESSAGE_TEMPLATE.to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                ..OutgoingEmail::default()
            };
            let options = EmailSendOptions {
                project_id: Some(self.case.project_id.to_string()),
                timeout: Some(EMAIL_TIMEOUT),
                about: EmailAbout {
                    user_id: Some(person.id.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            if let Err(error) = mail.send(&email, &options).await {
                failures.push((person.id, error.to_string()));
            }
        }
        let not_sent = self.describe_not_emailed(&failures).await;
        let sent = people.0.len() - not_sent.len();
        if sent == 0 {
            return Ok(Outcome::failed(format!(
                "No email was sent. {}",
                not_sent.join(" ")
            )));
        }
        let count = sent.to_string();
        let who = if sent == 1 { "person" } else { "people" };
        let summary = if not_sent.is_empty() {
            said(&["Emailed ", " ", "."], &[&count, who])
        } else {
            let missed = not_sent.len().to_string();
            said(
                &["Emailed ", " ", "; ", " could not be emailed."],
                &[&count, who, &missed],
            )
        };
        let mut outcome = Outcome::succeeded(summary).about(EVENT_NOTIFICATION);
        if !not_sent.is_empty() {
            let items: Vec<MarkdownArg<'_>> = not_sent.iter().map(MarkdownArg::from).collect();
            outcome.details = Some(FeedMarkdown::bullet_list(&items, None));
        }
        Ok(outcome)
    }

    /// Posts the message in the channel the step names, as the project's bot (`postToChannel`).
    pub(super) async fn post_to_channel(
        &self,
        workspace_type: WorkspaceType,
    ) -> Result<Outcome, String> {
        let channel = self.step.text("channelName").to_string();
        let values = self.template_values().await?;
        let blocks = [PostBlock::Markdown(
            self.message_markdown(&values).into_string(),
        )];
        let channels = [channel.clone()];
        let team = self.step.text("microsoftTeamsTeamId");
        let text = format!("{}: {}", values.number, values.title);
        let post = BotPost {
            channel_names: &channels,
            team_id: (!team.is_empty()).then_some(team),
            text: Some(&text),
            ..BotPost::new(workspace_type, &blocks)
        };
        let posts = match &self.deps.workspace_bot_posts {
            Some(posts) => posts.clone(),
            None => workspace_bot_posts_of(self.deps),
        };
        let response = posts.post(self.case.project_id, &post).await;
        let product = match workspace_type {
            WorkspaceType::Slack => "Slack",
            _ => "Microsoft Teams",
        };
        if let Some(error) = not_posted(&response, &channel, product) {
            return Ok(Outcome::failed(error));
        }
        Ok(Outcome::succeeded(said(
            &["Posted the case to ", " channel **#", "**."],
            &[product, &channel],
        ))
        .about(EVENT_NOTIFICATION))
    }
}

/// The people of `rows` with an address.
fn people_of(rows: Vec<(Uuid, Option<String>)>) -> Vec<Person> {
    rows.into_iter()
        .filter_map(|(id, email)| {
            let email = email.filter(|email| !email.trim().is_empty())?;
            Some(Person { id, email })
        })
        .collect()
}

/// Why nothing was posted, when nothing was: each channel's error, else why the workspace sent
/// nothing, else the step's own words.
fn not_posted(response: &BotPostResponse, channel: &str, product: &str) -> Option<String> {
    if !response.threads.is_empty() {
        return None;
    }
    let errors: Vec<String> = response
        .errors
        .iter()
        .map(|error| {
            let name = if error.channel_name.is_empty() {
                channel
            } else {
                &error.channel_name
            };
            describe_channel_error(name, &error.error)
        })
        .collect();
    Some(if !errors.is_empty() {
        errors.join(" ")
    } else if let Some(reason) = response.not_sent_reason.clone().filter(|r| !r.is_empty()) {
        reason
    } else {
        format!("Nothing was posted: the project is not connected to {product}, or the channel #{channel} was not found.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_says_no_address() {
        assert_eq!(
            without_addresses("550 5.1.1 <ana@acme.com>:  Recipient address rejected\n"),
            "550 5.1.1 [address] Recipient address rejected"
        );
    }

    #[test]
    fn a_channel_error_names_the_channel_once() {
        assert_eq!(
            describe_channel_error("secops", "Error from Slack is_archived"),
            "#secops: Error from Slack is_archived"
        );
        assert_eq!(
            describe_channel_error("#secops", "The Slack channel #secops was not found."),
            "The Slack channel #secops was not found."
        );
        assert_eq!(
            describe_channel_error("Security", ""),
            "#Security: The message was not posted."
        );
    }
}

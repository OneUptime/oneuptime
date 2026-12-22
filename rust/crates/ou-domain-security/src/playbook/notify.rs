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
use ou_domain_platform::data_security::integrations::owners_to_notify;
use ou_domain_platform::security_case_notifications::{
    security_case_summary_markdown, CaseSummary,
};
use ou_domain_platform::security_signals::entities::{SecurityEntity, ENTITY_DATA_STORE};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{user_text, FEED_NOBODY_NAMED};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::workspace_bot_posts::{BotPost, BotPostResponse, PostBlock};
use ou_workers::executors::workspace_summaries::workspace_bot_posts_of;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

/// The most data stores one `Notify Data Store Owners` step emails the owners of
/// (`MAX_NOTIFIED_DATA_STORES`).
pub const MAX_NOTIFIED_DATA_STORES: usize = 10;
const DATA_STORE_ENTITY_PREFIX: &str = "data-store:";
const DATA_SENSITIVITIES: [&str; 4] = ["Public", "Internal", "Confidential", "Restricted"];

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

    /// Emails the owners of the data stores named by the case (`NotifyDataStoreOwners`,
    /// `SecurityPlaybookDataStoreOwners.notify`).
    pub(super) async fn notify_data_store_owners(&self) -> Result<Outcome, String> {
        let keys = get_case_data_store_keys(&self.case.entities);
        if keys.is_empty() {
            return Ok(Outcome::skipped(said(
                &["The case names no data store."],
                &[],
            )));
        }
        let stores = find_case_data_stores(&self.deps.pool, self.case.project_id, &keys).await?;
        if stores.is_empty() {
            return Ok(Outcome::skipped(said(
                &["The data stores the case names are no longer in Data Security."],
                &[],
            )));
        }

        // Each owner once, in discovery order, with every store of theirs the case is about.
        let mut recipients: Vec<(Uuid, String, Vec<&CaseDataStore>)> = Vec::new();
        let mut without_owners: Vec<&CaseDataStore> = Vec::new();

        for store in &stores {
            let owners = owners_to_notify(&self.deps.pool, self.case.project_id, store.id)
                .await
                .map_err(|error| format!("The data store's owners could not be read: {error}"))?;
            if owners.is_empty() {
                without_owners.push(store);
                continue;
            }
            for owner in owners {
                if let Some((_, _, owned)) =
                    recipients.iter_mut().find(|(id, _, _)| *id == owner.id)
                {
                    owned.push(store);
                } else {
                    recipients.push((owner.id, owner.email, vec![store]));
                }
            }
        }

        let without_owners_lines: Vec<MarkdownText> = without_owners
            .iter()
            .map(|store| {
                let described = describe_owned_store(store);
                FeedMarkdown::template(
                    &["", " has no owner."],
                    &[MarkdownArg::Markdown(&described)],
                )
            })
            .collect();

        if recipients.is_empty() {
            let summary = if without_owners.len() == 1 {
                said(
                    &["No owner to email: the data store the case is about has none."],
                    &[],
                )
            } else {
                let count = without_owners.len().to_string();
                said(
                    &[
                        "No owner to email: none of the ",
                        " data stores the case is about has one.",
                    ],
                    &[&count],
                )
            };
            let mut outcome = Outcome::skipped(summary);
            let args: Vec<MarkdownArg<'_>> = without_owners_lines
                .iter()
                .map(MarkdownArg::Markdown)
                .collect();
            outcome.details = Some(FeedMarkdown::bullet_list(&args, None));
            return Ok(outcome);
        }

        let values = self.template_values().await?;
        let subject = format!("[{}] {}", values.number, values.title);
        let template = self.step.text("message");
        let mail = self.deps.effective_mail_service();
        let mut failures: Vec<(Uuid, String)> = Vec::new();

        for (owner_id, owner_email, owned_stores) in &recipients {
            let md = build_data_store_owners_message(&values, owned_stores, template);
            let html = ou_markdown::render_email_markdown(md.as_str());
            let vars = Map::from_iter([
                ("subject".to_string(), json!(subject)),
                ("message".to_string(), json!(html)),
            ]);
            let email = OutgoingEmail {
                to_email: owner_email.clone(),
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
                    user_id: Some(owner_id.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            if let Err(error) = mail.send(&email, &options).await {
                failures.push((*owner_id, error.to_string()));
            }
        }

        let not_sent = self.describe_not_emailed(&failures).await;
        let sent = recipients.len() - not_sent.len();
        let notified_stores = stores.len() - without_owners.len();

        if sent == 0 {
            return Ok(Outcome::failed(format!(
                "No email was sent. {}",
                not_sent.join(" ")
            )));
        }

        let owners_text = plural(sent, "owner", "owners");
        let stores_text = plural(notified_stores, "data store", "data stores");
        let summary = if not_sent.is_empty() {
            said(&["Emailed ", " of ", "."], &[&owners_text, &stores_text])
        } else {
            let missed = not_sent.len().to_string();
            said(
                &["Emailed ", " of ", "; ", " could not be emailed."],
                &[&owners_text, &stores_text, &missed],
            )
        };

        let mut detail_items: Vec<MarkdownText> = without_owners_lines;
        for line in &not_sent {
            detail_items.push(said(&["Not emailed: ", ""], &[line]));
        }
        let mut outcome = Outcome::succeeded(summary).about(EVENT_NOTIFICATION);
        if !detail_items.is_empty() {
            let args: Vec<MarkdownArg<'_>> =
                detail_items.iter().map(MarkdownArg::Markdown).collect();
            outcome.details = Some(FeedMarkdown::bullet_list(&args, None));
        }
        Ok(outcome)
    }
}

/// A data store row read for `Notify Data Store Owners` (`findCaseDataStores`).
#[derive(Debug, Clone)]
pub(crate) struct CaseDataStore {
    pub id: Uuid,
    pub name: String,
    pub store_key: String,
    pub sensitivity: Option<String>,
    pub sensitivity_override: Option<String>,
}

fn plural(count: usize, one: &str, other: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { other })
}

/// Whether `value` carries the `"data-store:"` prefix (`isDataStoreEntityValue`).
pub fn is_data_store_entity_value(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.len() > DATA_STORE_ENTITY_PREFIX.len()
        && trimmed[..DATA_STORE_ENTITY_PREFIX.len()].eq_ignore_ascii_case(DATA_STORE_ENTITY_PREFIX)
}

/// The store key inside a `"data-store:<key>"` entity value, or `""`
/// (`getDataStoreKeyOfEntityValue`).
pub fn data_store_key_of_entity_value(value: &str) -> String {
    if is_data_store_entity_value(value) {
        value.trim()[DATA_STORE_ENTITY_PREFIX.len()..]
            .trim()
            .to_string()
    } else {
        String::new()
    }
}

/// The keys of the data stores a case names, each once in order, up to
/// [`MAX_NOTIFIED_DATA_STORES`] (`getCaseDataStoreKeys`).
pub fn get_case_data_store_keys(entities: &[SecurityEntity]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for entity in entities {
        if entity.entity_type != ENTITY_DATA_STORE && !is_data_store_entity_value(&entity.value) {
            continue;
        }
        let key = data_store_key_of_entity_value(&entity.value);
        if !key.is_empty() && !keys.contains(&key) {
            keys.push(key);
            if keys.len() >= MAX_NOTIFIED_DATA_STORES {
                break;
            }
        }
    }
    keys
}

/// Effective store sensitivity (`getEffectiveStoreSensitivity`).
fn effective_store_sensitivity<'a>(
    sensitivity: Option<&'a str>,
    sensitivity_override: Option<&'a str>,
) -> &'a str {
    if let Some(override_val) = sensitivity_override.filter(|s| DATA_SENSITIVITIES.contains(s)) {
        return override_val;
    }
    if let Some(val) = sensitivity.filter(|s| DATA_SENSITIVITIES.contains(s)) {
        return val;
    }
    "Public"
}

fn describe_owned_store(store: &CaseDataStore) -> MarkdownText {
    let label = if !store.name.is_empty() {
        store.name.as_str()
    } else {
        store.store_key.as_str()
    };
    let sensitivity = effective_store_sensitivity(
        store.sensitivity.as_deref(),
        store.sensitivity_override.as_deref(),
    );
    said(&["**", "** (", " data)"], &[label, sensitivity])
}

fn build_data_store_owners_message(
    values: &CaseValues,
    stores: &[&CaseDataStore],
    template: &str,
) -> MarkdownText {
    let lead = if !template.trim().is_empty() {
        values.render(template)
    } else {
        let noun = if stores.len() == 1 {
            "a data store"
        } else {
            "data stores"
        };
        said(
            &["Security case **", "**, ", ", is about ", " you own:"],
            &[&values.number, &values.title, noun],
        )
    };
    let described: Vec<MarkdownText> = stores.iter().map(|s| describe_owned_store(s)).collect();
    let bullet_args: Vec<MarkdownArg<'_>> = described.iter().map(MarkdownArg::Markdown).collect();
    let bullets = FeedMarkdown::bullet_list(&bullet_args, None);
    let link = FeedMarkdown::link(MarkdownArg::Text("Open the case"), &values.url);
    FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&lead),
            MarkdownArg::Markdown(&bullets),
            MarkdownArg::Markdown(&link),
        ],
        "\n\n",
    )
}

/// Finds a case's data stores by `storeKey` (or fallback UUID `_id`), each once in `keys` order
/// (`findCaseDataStores`).
pub(crate) async fn find_case_data_stores(
    pool: &PgPool,
    project_id: Uuid,
    keys: &[String],
) -> Result<Vec<CaseDataStore>, String> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "storeKey", "sensitivity", "sensitivityOverride"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "storeKey" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(keys)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("The case's data stores could not be read: {error}"))?;

    let mut by_key_or_id: Vec<CaseDataStore> =
        rows.into_iter().filter_map(read_store_row).collect();
    let found_keys: HashSet<String> = by_key_or_id.iter().map(|s| s.store_key.clone()).collect();
    let missing_ids: Vec<Uuid> = keys
        .iter()
        .filter(|key| !found_keys.contains(key.as_str()))
        .filter_map(|key| Uuid::parse_str(key).ok())
        .collect();

    if !missing_ids.is_empty() {
        let id_rows = sqlx::query(
            r#"SELECT "_id", "name", "storeKey", "sensitivity", "sensitivityOverride"
               FROM "DataStore"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&missing_ids)
        .fetch_all(pool)
        .await
        .map_err(|error| format!("The case's data stores by id could not be read: {error}"))?;
        by_key_or_id.extend(id_rows.into_iter().filter_map(read_store_row));
    }

    let mut ordered: Vec<CaseDataStore> = Vec::new();
    for key in keys {
        if let Some(store) = by_key_or_id
            .iter()
            .find(|c| c.store_key == *key || c.id.to_string() == *key)
        {
            if !ordered.iter().any(|kept| kept.id == store.id) {
                ordered.push(store.clone());
            }
        }
    }
    Ok(ordered)
}

fn read_store_row(row: sqlx::postgres::PgRow) -> Option<CaseDataStore> {
    let id: Uuid = row.try_get("_id").ok()?;
    Some(CaseDataStore {
        id,
        name: row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default(),
        store_key: row
            .try_get::<Option<String>, _>("storeKey")
            .ok()
            .flatten()
            .unwrap_or_default(),
        sensitivity: row.try_get("sensitivity").ok().flatten(),
        sensitivity_override: row.try_get("sensitivityOverride").ok().flatten(),
    })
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

    #[test]
    fn case_data_store_keys_extract_prefixed_keys_once_in_order() {
        let entities = vec![
            SecurityEntity {
                entity_type: ENTITY_DATA_STORE.to_string(),
                value: "data-store:s3://customer-pii".to_string(),
            },
            SecurityEntity {
                entity_type: "Other".to_string(),
                value: "DATA-STORE:rds://prod-db".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_DATA_STORE.to_string(),
                value: "data-store:s3://customer-pii".to_string(),
            },
            SecurityEntity {
                entity_type: "Host".to_string(),
                value: "web-1".to_string(),
            },
        ];
        assert_eq!(
            get_case_data_store_keys(&entities),
            vec!["s3://customer-pii", "rds://prod-db"]
        );

        let many: Vec<SecurityEntity> = (0..12)
            .map(|i| SecurityEntity {
                entity_type: ENTITY_DATA_STORE.to_string(),
                value: format!("data-store:s3://b-{i}"),
            })
            .collect();
        assert_eq!(
            get_case_data_store_keys(&many).len(),
            MAX_NOTIFIED_DATA_STORES
        );

        assert_eq!(
            effective_store_sensitivity(None, Some("Confidential")),
            "Confidential"
        );
        assert_eq!(effective_store_sensitivity(None, None), "Public");

        let empty_resp = BotPostResponse::default();
        assert!(not_posted(&empty_resp, "alerts", "Slack")
            .is_some_and(|s| s.contains("not connected to Slack")));
        let mut not_sent = BotPostResponse::default();
        not_sent.not_sent_reason = Some("workspace disabled".to_string());
        assert_eq!(
            not_posted(&not_sent, "alerts", "Slack").as_deref(),
            Some("workspace disabled")
        );
    }
}

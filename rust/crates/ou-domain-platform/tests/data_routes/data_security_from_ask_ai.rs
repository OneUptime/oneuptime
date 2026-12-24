//! Data Security as Ask AI reads it ([`reads`]), and its buttons as Ask AI presses them: what the
//! card of each change says, what is refused before anybody is asked, and what is done once
//! somebody approved it.

use crate::common::TestResult;
use crate::support::Platform;
use ou_ai::data_security_actions::{data_security_action, DataSecurityButtons, PressedBy};
use ou_ai::setup_actions::cards::LinePart;
use ou_ai::setup_actions::words::{Sentence, SentenceValue};
use ou_ai::setup_actions::{
    arguments_the_schema_takes, ActionFailure, ActionResult, Prepared, SetupRefusal,
};
use ou_db_pg::{InteractionProps, PgService, UserPermission, UserTenantAccessPermission};
use ou_domain_platform::data_security::actions::ask_ai::AskAiButtons;
use ou_domain_platform::state::PlatformConfig;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

mod findings_and_issues;
mod reads;
mod rules_and_proposals;
mod stores;

/// The sentences of the cards, as the Dashboard keeps them to translate them.
const DASHBOARD_SENTENCES: &str =
    include_str!("../../../../../packages/Common/Types/AI/AIDataSecurityActionWords.ts");
/// The words the cards of every action share, and those of the links under an answer.
const DASHBOARD_WORDS: [&str; 2] = [
    include_str!("../../../../../packages/Common/Types/AI/AIActionWords.ts"),
    include_str!("../../../../../packages/Common/Types/AI/AIReadTableWords.ts"),
];

/// Somebody of the project who asks Ask AI, with the buttons it presses for them.
struct Asker {
    buttons: AskAiButtons,
    service: Arc<PgService>,
    pool: PgPool,
    project: Uuid,
    user: &'static str,
    props: InteractionProps,
}

impl Asker {
    /// Somebody who holds each of `grants`: a permission, and the labels it is limited to.
    async fn holding(platform: &Platform, grants: &[(&str, &[String])]) -> TestResult<Self> {
        let (_, user) = platform.member_with(grants).await?;
        let mut props = InteractionProps::for_user(user, Some(platform.project.to_string()));
        props.user_tenant_access_permission.insert(
            platform.project.to_string(),
            UserTenantAccessPermission {
                permissions: grants
                    .iter()
                    .map(|(permission, labels)| UserPermission {
                        label_ids: labels.to_vec(),
                        ..UserPermission::allow(*permission)
                    })
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
        );
        Ok(Self {
            buttons: AskAiButtons::new(Arc::clone(&platform.state)),
            service: platform
                .state
                .hooked_service
                .clone()
                .ok_or("the platform has no records' service")?,
            pool: platform.pool.clone(),
            project: Uuid::parse_str(platform.project)?,
            user,
            props,
        })
    }

    async fn owner(platform: &Platform) -> TestResult<Self> {
        Self::holding(platform, &[("ProjectOwner", &[])]).await
    }

    fn by(&self) -> PressedBy<'_> {
        PressedBy {
            project_id: self.project,
            props: &self.props,
            service: &self.service,
            pool: &self.pool,
        }
    }

    /// A model's call as its card is made: what the action takes of it, prepared, and why it is
    /// not offered.
    async fn asked(
        &self,
        action: &str,
        call: &Value,
    ) -> TestResult<(Prepared, Option<SetupRefusal>)> {
        let button = data_security_action(action).ok_or("no action has this name")?;
        let given = call.as_object().ok_or("a call is an object")?;
        let taken = arguments_the_schema_takes(button, given);
        let prepared = self.buttons.prepare(action, taken, self.by()).await;
        let refused = self
            .buttons
            .check(action, &prepared.arguments, self.by())
            .await;
        Ok((prepared, refused))
    }

    /// What the card of a call says; an error when the call is not offered.
    async fn card(&self, action: &str, call: &Value) -> TestResult<Card> {
        let (prepared, refused) = self.asked(action, call).await?;
        if let Some(refused) = refused {
            return Err(format!("{action} is not offered: {}", refused.told_model).into());
        }
        let effects = prepared.words.effects.as_ref().ok_or("no effects")?;
        let title = prepared.words.title.as_ref().ok_or("no title")?;
        let asks_first =
            self.buttons
                .asks_in_every_mode(action, &prepared.arguments, &prepared.words);
        assert_eq!(asks_first, effects.asks_because.is_some(), "{action}");
        Ok(Card {
            title: said(title),
            changes: effects.changes.iter().map(said).collect(),
            stops_working: effects.stops_working.iter().map(said).collect(),
            costs: effects.costs.iter().map(said).collect(),
            asks_because: effects.asks_because.as_ref().map(said),
        })
    }

    /// Why a call is not offered; an error when it is.
    async fn refusal(&self, action: &str, call: &Value) -> TestResult<String> {
        let (_, refused) = self.asked(action, call).await?;
        Ok(refused
            .ok_or_else(|| format!("{action} is offered: {call}"))?
            .told_model)
    }

    /// Runs a call with the arguments its card was made of, as an approval does.
    async fn approve(
        &self,
        action: &str,
        call: &Value,
    ) -> TestResult<Result<ActionResult, ActionFailure>> {
        let (prepared, refused) = self.asked(action, call).await?;
        assert_eq!(refused, None, "{action}");
        Ok(self.run(action, &prepared.arguments).await)
    }

    async fn run(
        &self,
        action: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ActionResult, ActionFailure> {
        self.buttons.run(action, arguments, self.by()).await
    }

    /// An approved call that was done: what the model is told, and the card under the answer.
    async fn done(&self, action: &str, call: &Value) -> TestResult<Done> {
        let result = self
            .approve(action, call)
            .await?
            .map_err(|failure| format!("{action} failed: {failure:?}"))?;
        said(&result.citation);
        let card = result.card.ok_or("no card under the answer")?;
        assert_eq!(card.link, result.citation_target, "{action}");
        Ok(Done {
            told: result.text_for_llm,
            title: card.title,
            lines: card
                .line
                .iter()
                .map(|part| match part {
                    LinePart::Sentence(sentence) => said(sentence),
                    LinePart::Text(text) => text.clone(),
                })
                .collect(),
            link: card.link.ok_or("the card opens no page")?,
        })
    }
}

/// What a card says, in English.
#[derive(Debug, Default, PartialEq, Eq)]
struct Card {
    title: String,
    changes: Vec<String>,
    stops_working: Vec<String>,
    costs: Vec<String>,
    asks_because: Option<String>,
}

/// What is left of an action that was done: what the model is told, and the card under the answer.
#[derive(Debug)]
struct Done {
    told: String,
    title: &'static str,
    lines: Vec<String>,
    link: Value,
}

/// A sentence in English, which has to be one that the Dashboard translates.
fn said(sentence: &Sentence) -> String {
    for template in std::iter::once(sentence.template).chain(sentence.one) {
        let written = format!("\"{template}\"");
        let mut lists = DASHBOARD_WORDS.iter().chain([&DASHBOARD_SENTENCES]);
        assert!(
            lists.any(|list| list.contains(&written)),
            "the Dashboard has no sentence {written}"
        );
    }
    for (_, value) in &sentence.values {
        if let SentenceValue::List(items) = value {
            for item in items {
                said(item);
            }
        }
    }
    sentence.english()
}

/// The Dashboard's own sentence, by its list and its name there.
fn dashboard_sentence(list: &str, name: &str) -> TestResult<&'static str> {
    DASHBOARD_SENTENCES
        .split_once(&format!("export const AI_DATA_SECURITY_ACTION_{list}: {{"))
        .and_then(|(_, rest)| rest.split_once("} = {"))
        .and_then(|(_, rest)| rest.split_once("\n};"))
        .and_then(|(sentences, _)| sentences.split_once(&format!("\n  {name}: translationKey(")))
        .and_then(|(_, rest)| rest.split('"').nth(1))
        .ok_or_else(|| format!("the Dashboard has no {name} among the {list}").into())
}

fn lines(sentences: &[&str]) -> Vec<String> {
    sentences.iter().map(ToString::to_string).collect()
}

/// The link to a store's own page.
fn store_view(store: Uuid) -> Value {
    json!({ "type": "DataStoreView", "params": { "dataStoreId": store } })
}

/// The link to an issue's own page.
fn issue_view(issue: Uuid) -> Value {
    json!({ "type": "DataSecurityIssueView", "params": { "dataSecurityIssueId": issue } })
}

/// A cloud connection that may change stores, or with `response` as its setting.
async fn insert_connection(platform: &Platform, name: &str, response: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "CloudConnection"
                   ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
               VALUES ('{id}', 1, '{{project}}', '{name}', 'aws', true, '{{
                   "dataSecurity": "configuration", "dataSecurityResponse": "{response}",
                   "roleArn": "arn:aws:iam::111122223333:role/R", "externalId": "ext-1"}}',
                   '{}')"#,
            ou_crypto::encrypt("{}", &PlatformConfig::default().encryption_secret)
        )])
        .await?;
    Ok(id)
}

async fn insert_store(
    platform: &Platform,
    name: &str,
    kind: &str,
    connection: Option<Uuid>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let connection = connection.map_or_else(|| "NULL".to_string(), |id| format!("'{id}'"));
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "region", "cloudAccountNumber", "sensitivity", "cloudConnectionId",
                   "isArchived", "posture")
               VALUES ('{id}', 1, '{{project}}', '{name}', 'cloud:{id}', '{kind}', 'aws',
                   'us-east-1', '111122223333', 'Restricted', {connection}, false, '{{}}')"#
        )])
        .await?;
    Ok(id)
}

/// A store of what a service sends: its logs, or its metrics.
async fn insert_telemetry_store(
    platform: &Platform,
    name: &str,
    kind: &str,
    service: Uuid,
) -> TestResult<Uuid> {
    let id = insert_store(platform, name, kind, None).await?;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{service}', 1, '{{project}}', '{name}', 'service-{service}')
                   ON CONFLICT DO NOTHING"#
            ),
            &format!(
                r#"UPDATE "DataStore"
                      SET "serviceId" = '{service}', "provider" = 'oneuptime',
                          "storeKey" = 'telemetry:{service}:{kind}'
                    WHERE "_id" = '{id}'"#
            ),
        ])
        .await?;
    Ok(id)
}

async fn insert_issue(
    platform: &Platform,
    store: Uuid,
    check: &str,
    title: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "status", "severity", "riskScore")
               VALUES ('{id}', 1, '{{project}}', '{store}', 'issue:{id}', '{check}', '{title}',
                   'Open', 'High', 70)"#
        )])
        .await?;
    Ok(id)
}

/// A finding of a data type, by its id and its name, at a place of a store.
async fn insert_finding(
    platform: &Platform,
    store: Uuid,
    data_type: (&str, &str),
    location: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let place = if location.starts_with("attributes.") {
        "Attribute"
    } else {
        "Column"
    };
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "location", "locationKind", "dataTypeId", "dataTypeName",
                   "confidence", "matchCount", "isConfirmed", "isSuppressed", "isScrubbed",
                   "lastSeenAt")
               VALUES ('{id}', 1, '{{project}}', '{store}', 'finding:{id}', '{location}', '{place}',
                   '{}', '{}', 'High', 5, false, false, false, NOW())"#,
            data_type.0, data_type.1
        )])
        .await?;
    Ok(id)
}

const EMAIL: (&str, &str) = ("email-address", "Email address");

/// A team of the project with one member, who has a name.
async fn insert_team(platform: &Platform, team: &str, member: &str) -> TestResult<(Uuid, Uuid)> {
    let (team_id, user_id) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{user_id}', 1, '{user_id}@example.com', '{member}', 'user-{user_id}')"#
            ),
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team_id}', 1, '{{project}}', '{team}', 'team-{team_id}')"#
            ),
            &format!(
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId",
                       "hasAcceptedInvitation")
                   VALUES (1, '{{project}}', '{team_id}', '{user_id}', true)"#
            ),
        ])
        .await?;
    Ok((team_id, user_id))
}

async fn insert_label(platform: &Platform, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                VALUES ('{id}', 1, '{{project}}', '{name}', 'label-{id}', '#112233')"##
        )])
        .await?;
    Ok(id)
}

/// The link to a page of Data Security's Settings.
fn settings_page(path: &str, title: &str) -> Value {
    json!({
        "type": "DashboardPage",
        "params": {
            "path": format!("/dashboard/:projectId/data-security/settings/{path}"),
            "title": title,
        },
    })
}

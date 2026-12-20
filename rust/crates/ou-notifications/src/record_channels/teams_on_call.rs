//! Who is on call, mentioned in a new Microsoft Teams channel (Node's
//! `MicrosoftTeamsOnCallMention`): nobody can be added to a Teams channel, so whoever the rule
//! would add from its on-call schedules is told of it there.
//!
//! > 📟 On call now: @Ana Lee (Primary) and @Bob Ray (Secondary).

use ou_db_pg::workspace_messaging::{
    OnCallInChannel, WorkspaceMention, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_markdown::{cut_to_length, FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{user_text, FEED_NOBODY_NAMED};
use uuid::Uuid;

use super::people::{connected_accounts, emails};
use super::reads::Connection;
use super::RecordChannels;
use crate::workspace_bot_posts::{BotPost, PostBlock};
use crate::workspace_user_groups::teams::{find_person, RosterMember};
use crate::workspace_user_groups::Person;

/// The most people one message names (`MICROSOFT_TEAMS_ON_CALL_MAX_NAMED`).
const MOST_NAMED: usize = 25;

/// The most schedules named after one person.
const MOST_SCHEDULES: usize = 5;

/// The longest name of a person or a schedule.
const MAX_NAME_LENGTH: usize = 100;

/// Somebody on call, as the message names them (`MicrosoftTeamsOnCallPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct OnCallPerson {
    name: String,
    schedules: Vec<String>,
    /// Their Microsoft Entra object id; none for somebody who is not in the team.
    account: Option<String>,
}

/// A name as a mention shows it: without the characters a card's Markdown or the mention would
/// read, and on one line (`getMentionName`).
fn mention_name(name: &str) -> String {
    let plain: String = name
        .chars()
        .filter(|c| !"<>&*_`~[]\\|#".contains(*c))
        .collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    cut_to_length(&line, MAX_NAME_LENGTH).trim().to_string()
}

/// The schedules somebody is on call in, after their name: " (Primary, EU)".
fn schedules_text(person: &OnCallPerson) -> MarkdownText {
    let names: Vec<&str> = person
        .schedules
        .iter()
        .map(|name| cut_to_length(name.trim(), MAX_NAME_LENGTH))
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return MarkdownText::default();
    }
    let shown: Vec<MarkdownArg<'_>> = names
        .iter()
        .take(MOST_SCHEDULES)
        .map(|name| MarkdownArg::Text(name))
        .collect();
    let more = names.len().saturating_sub(MOST_SCHEDULES);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    FeedMarkdown::template(
        &[" (", "", ")"],
        &[
            MarkdownArg::Markdown(&FeedMarkdown::join(&shown, ", ")),
            MarkdownArg::Text(&more),
        ],
    )
}

/// "a", "a and b", "a, b and c".
fn list(people: &[String]) -> String {
    match people.split_last() {
        Some((last, first)) if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => people.concat(),
    }
}

/// The message's lines, whom it mentions, and what a notification shows of it (`buildMessage`).
fn message(people: &[OnCallPerson]) -> Option<(Vec<String>, Vec<WorkspaceMention>, String)> {
    let named = &people[..people.len().min(MOST_NAMED)];
    let mut mentions = Vec::new();
    let (mut in_team, mut elsewhere) = (Vec::new(), Vec::new());
    let (mut names_in_team, mut names_elsewhere) = (Vec::new(), Vec::new());
    for person in named {
        let schedules = schedules_text(person);
        let name = mention_name(&person.name);
        match person.account.as_ref().filter(|_| !name.is_empty()) {
            Some(account) => {
                let text = format!("<at>{name}</at>");
                in_team.push(format!("{text}{}", schedules.as_str()));
                names_in_team.push(person.name.as_str());
                mentions.push(WorkspaceMention {
                    text,
                    workspace_user_id: account.clone(),
                    name,
                });
            }
            None => {
                let name =
                    FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&person.name)]);
                elsewhere.push(format!("{}{}", name.as_str(), schedules.as_str()));
                names_elsewhere.push(person.name.as_str());
            }
        }
    }
    if named.is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    if !in_team.is_empty() {
        lines.push(format!("📟 On call now: {}.", list(&in_team)));
    }
    if !elsewhere.is_empty() {
        let (is, not) = if elsewhere.len() == 1 {
            ("is", "is not")
        } else {
            ("are", "are not")
        };
        let too = if in_team.is_empty() { "" } else { " too" };
        lines.push(format!(
            "{} {is} on call{too}, but {not} in this team, so Microsoft Teams cannot show them this channel.",
            list(&elsewhere)
        ));
    }
    match people.len() - named.len() {
        0 => {}
        1 => lines.push("1 more person is on call.".to_string()),
        more => lines.push(format!("{more} more people are on call.")),
    }
    names_in_team.extend(names_elsewhere);
    let summary = format!("On call now: {}", names_in_team.join(", "));
    Some((lines, mentions, summary))
}

impl RecordChannels {
    /// Tells whoever is on call of a new Microsoft Teams channel, in it.
    pub(crate) async fn mention_who_is_on_call(
        &self,
        record: &WorkspaceRecord,
        connection: &Connection,
        channel: &WorkspaceRecordChannel,
        on_call: &[OnCallInChannel],
    ) {
        let (Ok(project_id), Some(team_id)) = (
            Uuid::try_parse(&record.project_id),
            connection.team_to_post_in(channel.team_id.as_deref()),
        ) else {
            return;
        };
        let roster = self
            .posts
            .teams_roster(project_id, &connection.auth, &team_id)
            .await;
        let ids: Vec<Uuid> = on_call
            .iter()
            .filter_map(|person| Uuid::try_parse(&person.user_id).ok())
            .collect();
        let read = async {
            let accounts =
                connected_accounts(&self.pool, project_id, connection.workspace_type, &ids).await?;
            Ok::<_, sqlx::Error>((accounts, emails(&self.pool, &ids).await?))
        };
        let (accounts, emails) = match read.await {
            Ok(read) => read,
            Err(error) => {
                tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "who is on call could not be read to mention them in a new Microsoft Teams channel"
                );
                return;
            }
        };
        let mut people = Vec::new();
        for (id, on_call) in ids.iter().zip(on_call) {
            let name = user_text(&self.service, &on_call.user_id, Some(&record.project_id))
                .await
                .ok()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| FEED_NOBODY_NAMED.to_string());
            let account = accounts.get(id).cloned();
            let person = Person {
                user_id: on_call.user_id.clone(),
                email: emails.get(id).cloned().unwrap_or_default(),
                connected_workspace_user_id: account.clone(),
            };
            // Without the team's roster, only a connected account is known to be in it.
            let member: Option<&RosterMember> = roster
                .as_ref()
                .and_then(|roster| find_person(roster, &person));
            people.push(OnCallPerson {
                name: member
                    .map(|member| member.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(name),
                schedules: on_call.schedules.clone(),
                account: if roster.is_some() {
                    member.map(|member| member.aad_object_id.clone())
                } else {
                    account
                },
            });
        }
        let Some((lines, mentions, summary)) = message(&people) else {
            return;
        };
        let blocks: Vec<PostBlock> = lines.into_iter().map(PostBlock::Markdown).collect();
        let channel_ids = [channel.id.clone()];
        let post = BotPost {
            channel_ids: &channel_ids,
            team_id: Some(&team_id),
            text: Some(&summary),
            mentions: &mentions,
            ..BotPost::new(connection.workspace_type, &blocks)
        };
        // Posted straight to the channel (`sendAdaptiveCardToChannel`): how it went is written
        // down nowhere.
        self.send_part(record, connection, &post, None, &mut Vec::new())
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str, schedules: &[&str], account: Option<&str>) -> OnCallPerson {
        OnCallPerson {
            name: name.to_string(),
            schedules: schedules.iter().map(ToString::to_string).collect(),
            account: account.map(str::to_string),
        }
    }

    #[test]
    fn whoever_is_on_call_is_mentioned_and_the_rest_are_named() {
        let (lines, mentions, summary) = message(&[
            person("Ana <Lee>", &["Primary", "EU"], Some("aad-ana")),
            person("Bob", &[], Some("aad-bob")),
            person("Cy", &["Night"], None),
        ])
        .unwrap_or_default();
        assert_eq!(
            lines,
            [
                "📟 On call now: <at>Ana Lee</at> (Primary, EU) and <at>Bob</at>.",
                "**Cy** (Night) is on call too, but is not in this team, so Microsoft Teams cannot show them this channel.",
            ]
        );
        assert_eq!(mentions[0].text, "<at>Ana Lee</at>");
        assert_eq!(mentions[0].workspace_user_id, "aad-ana");
        assert_eq!(summary, "On call now: Ana <Lee>, Bob, Cy");
        assert_eq!(message(&[]), None);
    }

    #[test]
    fn a_message_is_no_roster() {
        let many: Vec<OnCallPerson> = (0..27)
            .map(|at| person(&format!("P{at}"), &[], Some("aad")))
            .collect();
        let (lines, mentions, _) = message(&many).unwrap_or_default();
        assert_eq!(mentions.len(), MOST_NAMED);
        assert_eq!(
            lines.last().map(String::as_str),
            Some("2 more people are on call.")
        );
    }
}

//! What somebody asked for in a chat, kept while they choose which of their projects it is for,
//! and the project of a conversation (Node's `WorkspaceProjectChoiceStore`).
//!
//! They choose with a button for each project, which carries the project and a token. What they
//! asked for is kept in the cache under a hash of the token, for half an hour: as long as Slack
//! takes answers at the address of a request. Whoever asked can choose once, nobody else can.

use std::time::Duration;

use ou_cache::CacheBackend;
use ou_crypto::sha256_hex;
use ou_markdown::fit_text_to_length;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::seen_deliveries::SeenDeliveries;
use crate::chat_members::ChatWorkspace;
use crate::chat_project::NamedProject;
use crate::connect_requests::{generate_oauth_token, is_well_formed_token};

/// How long what was asked waits for a choice.
const WAITS_FOR: Duration = Duration::from_secs(30 * 60);

/// The most projects somebody chooses from: Slack takes 25 buttons in a row, and nobody reads
/// through more.
const MOST_CHOICES: usize = 25;

/// The most a button shows of a name: Slack's limit.
const MAX_TITLE_LENGTH: usize = 75;

/// Who asks for something in a chat.
#[derive(Debug, Clone, Copy)]
pub(super) struct Asker<'a> {
    pub(super) workspace: ChatWorkspace<'a>,
    pub(super) chat_user_id: &'a str,
}

/// The button of a project somebody can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Choice {
    pub(super) title: String,
    /// What the button carries: `<project id>:<token>`.
    pub(super) value: String,
}

/// Why a press of such a button changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NotTaken {
    /// They chose already, or too long after they asked.
    Gone,
    /// Somebody else asked.
    SomebodyElses,
}

#[derive(Serialize, Deserialize)]
struct Kept<R> {
    workspace_id: String,
    chat_user_id: String,
    projects: Vec<NamedProject>,
    request: R,
}

fn key_of(token: &str) -> String {
    format!("chat-project-choice-{}", sha256_hex(token.as_bytes()))
}

/// Keeps `request` until `asker` chooses one of `projects`, and returns the buttons to choose
/// with. None where they cannot choose: of too many projects, and without a cache that keeps it.
pub(super) async fn keep<R: Serialize>(
    cache: Option<&dyn CacheBackend>,
    asker: Asker<'_>,
    projects: &[NamedProject],
    request: &R,
) -> Option<Vec<Choice>> {
    let cache = cache?;
    if projects.len() > MOST_CHOICES {
        return None;
    }
    let kept = serde_json::to_string(&Kept {
        workspace_id: asker.workspace.id().to_owned(),
        chat_user_id: asker.chat_user_id.to_owned(),
        projects: projects.to_vec(),
        request,
    });
    let kept = kept
        .inspect_err(
            |error| tracing::error!(%error, "Could not write down what a project is chosen for."),
        )
        .ok()?;
    let token = generate_oauth_token();
    cache
        .set(&key_of(&token), kept, WAITS_FOR)
        .await
        .inspect_err(
            |error| tracing::error!(%error, "Could not keep what a project is chosen for."),
        )
        .ok()?;
    let choices = projects.iter().map(|project| Choice {
        title: fit_text_to_length(&project.name, MAX_TITLE_LENGTH, "…"),
        value: format!("{}:{token}", project.project_id),
    });
    Some(choices.collect())
}

/// The project `asker` chose with a button that carries `value`, and what they asked for. It is
/// done once: whoever presses again, or in the place of somebody else, takes nothing.
pub(super) async fn take<R: DeserializeOwned>(
    cache: Option<&dyn CacheBackend>,
    seen: &SeenDeliveries,
    asker: Asker<'_>,
    value: &str,
) -> Result<(NamedProject, R), NotTaken> {
    let (project_id, token) = value.split_once(':').ok_or(NotTaken::Gone)?;
    let project_id: Uuid = project_id.parse().map_err(|_| NotTaken::Gone)?;
    let cache = cache.filter(|_| is_well_formed_token(token));
    let cache = cache.ok_or(NotTaken::Gone)?;
    let key = key_of(token);
    let kept = cache.get(&key).await.unwrap_or_else(|error| {
        tracing::error!(%error, "Could not read what a project was chosen for.");
        None
    });
    let kept: Kept<R> = serde_json::from_str(&kept.ok_or(NotTaken::Gone)?).map_err(|error| {
        tracing::error!(%error, "What a project was chosen for cannot be read.");
        NotTaken::Gone
    })?;
    if kept.workspace_id != asker.workspace.id() || kept.chat_user_id != asker.chat_user_id {
        return Err(NotTaken::SomebodyElses);
    }
    let mut offered = kept.projects.into_iter();
    let chosen = offered.find(|project| project.project_id == project_id);
    let chosen = chosen.ok_or(NotTaken::Gone)?;
    // Of two presses at once, one goes on.
    if !seen
        .is_first(Some(cache), &format!("{key}-taken"), WAITS_FOR)
        .await
    {
        return Err(NotTaken::Gone);
    }
    if let Err(error) = cache.delete(&key).await {
        tracing::debug!(%error, "What a project was chosen for stays until its time is over.");
    }
    Ok((chosen, kept.request))
}

/// Under what a conversation is remembered, which names nobody.
fn key_of_conversation(conversation: &[&str]) -> String {
    let conversation = json!(conversation).to_string();
    format!("chat-project-of-{}", sha256_hex(conversation.as_bytes()))
}

/// Remembers which project a conversation is about for `kept_for` from now on. What is not
/// remembered is asked again.
pub(super) async fn remember<P: Serialize>(
    cache: Option<&dyn CacheBackend>,
    conversation: &[&str],
    about: &P,
    kept_for: Duration,
) {
    let (Some(cache), Ok(about)) = (cache, serde_json::to_string(about)) else {
        return;
    };
    let key = key_of_conversation(conversation);
    if let Err(error) = cache.set(&key, about, kept_for).await {
        tracing::warn!(%error, "Could not remember the project of a conversation.");
    }
}

/// Which project a conversation is about. Whether its person may still act there is not known
/// from it.
pub(super) async fn remembered<P: DeserializeOwned>(
    cache: Option<&dyn CacheBackend>,
    conversation: &[&str],
) -> Option<P> {
    let kept = cache?.get(&key_of_conversation(conversation)).await;
    let kept = kept.unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not read the project of a conversation.");
        None
    })?;
    serde_json::from_str(&kept).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    fn project(number: u128, name: &str) -> NamedProject {
        NamedProject {
            project_id: Uuid::from_u128(number),
            name: name.to_owned(),
        }
    }

    #[tokio::test]
    async fn whoever_asked_chooses_once() -> Result<(), &'static str> {
        let cache = LocalCacheBackend::new(100);
        let cache: Option<&dyn CacheBackend> = Some(&cache);
        let seen = SeenDeliveries::default();
        let ada = Asker {
            workspace: ChatWorkspace::Slack("T0ACME"),
            chat_user_id: "U0ADA",
        };
        let long = "x".repeat(80);
        let projects = [project(1, "Production"), project(2, &long)];
        let kept = keep(cache, ada, &projects, &"who is on call?").await;
        let choices = kept.ok_or("nothing was kept")?;
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].title, "Production");
        assert_eq!(choices[1].title.chars().count(), MAX_TITLE_LENGTH);

        let first = &choices[0].value;
        let token = first.split_once(':').ok_or("no token")?.1;
        let not_offered = format!("{}:{token}", Uuid::from_u128(3));
        for value in [
            "",
            "Production",
            &format!("{}:x", Uuid::from_u128(1)),
            &not_offered,
        ] {
            let taken = take::<String>(cache, &seen, ada, value).await;
            assert_eq!(taken.err(), Some(NotTaken::Gone), "{value}");
        }
        for somebody_else in [
            Asker {
                chat_user_id: "U0BOB",
                ..ada
            },
            Asker {
                workspace: ChatWorkspace::Slack("T0OTHER"),
                ..ada
            },
        ] {
            let taken = take::<String>(cache, &seen, somebody_else, first).await;
            assert_eq!(taken.err(), Some(NotTaken::SomebodyElses));
        }
        // None of these spent it.
        let taken = take::<String>(cache, &seen, ada, first).await;
        let expected = (project(1, "Production"), "who is on call?".to_owned());
        assert_eq!(taken, Ok(expected));
        for choice in &choices {
            let again = take::<String>(cache, &seen, ada, &choice.value).await;
            assert_eq!(again.err(), Some(NotTaken::Gone));
        }

        let many: Vec<NamedProject> = (0..26).map(|n| project(n, "Production")).collect();
        assert_eq!(keep(cache, ada, &many, &"who is on call?").await, None);
        let without_a_cache = keep(None, ada, &projects, &"who is on call?").await;
        assert_eq!(without_a_cache, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_conversation_keeps_its_project() {
        let cache = LocalCacheBackend::new(100);
        let cache: Option<&dyn CacheBackend> = Some(&cache);
        let project_id = Uuid::from_u128(1);
        let hour = Duration::from_secs(3600);
        let conversation = ["T0ACME", "C0OPS", "1.2"];
        remember(cache, &conversation, &project_id, hour).await;
        let there: Option<Uuid> = remembered(cache, &conversation).await;
        assert_eq!(there, Some(project_id));
        let elsewhere: Option<Uuid> = remembered(cache, &["T0ACME", "C0OPS", "1.3"]).await;
        assert_eq!(elsewhere, None);
        let without_a_cache: Option<Uuid> = remembered(None, &conversation).await;
        assert_eq!(without_a_cache, None);
    }
}

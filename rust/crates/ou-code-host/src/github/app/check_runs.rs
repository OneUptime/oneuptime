//! A GitHub check run the OneUptime App writes on a pull request's head (Node's
//! `GitHubCheckRuns`).
//!
//! A production review of a GitHub pull request shows as a check beside its comment: one check
//! run per head commit, written when the review is done and edited when the same head is
//! reviewed again. Its Details open the review in OneUptime.
//!
//! It needs the App's "Checks: Read and write" permission. An installation whose owner has not
//! accepted it yet - GitHub refuses a token that asks for it (422, or 403) - gets no check
//! ([`CheckRunWrite::PermissionMissing`]), and its review is the comment alone.

use serde_json::{json, Value};

use super::conversation::ConversationRepository;
use super::{encode, GitHubApp, GitHubAppError, InstallationToken};

/// The permissions of the token a check run is written with.
pub const CHECK_RUN_PERMISSIONS: &[(&str, &str)] = &[("checks", "write"), ("metadata", "read")];

/// The longest title and summary GitHub takes, held a little under
/// (`CHECK_RUN_TITLE_MAX_LENGTH`, `CHECK_RUN_SUMMARY_MAX_LENGTH`).
pub const CHECK_RUN_TITLE_MAX_LENGTH: usize = 200;
pub const CHECK_RUN_SUMMARY_MAX_LENGTH: usize = 65_000;

/// How long an installation's refusal of Checks: write is kept, in seconds
/// (`CHECKS_PERMISSION_MISSING_SECONDS`).
pub const CHECKS_PERMISSION_MISSING_SECONDS: u64 = 60 * 60;

/// The cache namespace that refusal is kept under (`PERMISSION_MISSING_NAMESPACE`).
pub const CHECKS_PERMISSION_MISSING_NAMESPACE: &str = "github-checks-write-missing";

/// What a review's check concludes (`GitHubCheckRunConclusion`): it fails a pull request only
/// when its repository asks it to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckRunConclusion {
    /// Production has nothing to say about the change.
    Success,
    /// Something in production is worth a look, or the review is elsewhere.
    Neutral,
    /// The change leaks sensitive data the repository fails its check on, or is a feature
    /// change during an SLO freeze the repository fails on.
    Failure,
    /// A feature change during an SLO freeze the repository asks action for.
    ActionRequired,
}

impl CheckRunConclusion {
    /// As GitHub spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Neutral => "neutral",
            Self::Failure => "failure",
            Self::ActionRequired => "action_required",
        }
    }
}

/// A check run's content (`GitHubCheckRunContent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRunContent {
    /// The check's name in the pull request's checks list.
    pub name: String,
    pub head_sha: String,
    pub conclusion: CheckRunConclusion,
    pub title: String,
    /// Markdown, as GitHub draws a check's summary.
    pub summary: String,
    /// Where its Details link goes: the review in OneUptime.
    pub details_url: String,
    /// OneUptime's own id for what the check is of: the review's task.
    pub external_id: String,
}

/// A check run GitHub wrote (`GitHubCheckRunWritten`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRunWritten {
    pub check_run_id: i64,
    pub html_url: String,
}

/// What writing a check run came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckRunWrite {
    Written(CheckRunWritten),
    /// The installation does not let the App write checks (GitHub refused the token).
    PermissionMissing,
}

/// A text held to a length, cut on a whole character, marked where cut (`holdTo`).
pub fn hold_to(text: &str, max_length: usize) -> String {
    if text.chars().count() <= max_length {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_length.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// What GitHub is sent of a check (`buildBody`): done, with what it concluded and says, at
/// `completed_at`.
pub fn build_body(content: &CheckRunContent, completed_at: &str) -> Value {
    json!({
        "name": hold_to(&content.name, CHECK_RUN_TITLE_MAX_LENGTH),
        "status": "completed",
        "conclusion": content.conclusion.as_str(),
        "completed_at": completed_at,
        "details_url": content.details_url,
        "external_id": content.external_id,
        "output": {
            "title": hold_to(&content.title, CHECK_RUN_TITLE_MAX_LENGTH),
            "summary": hold_to(&content.summary, CHECK_RUN_SUMMARY_MAX_LENGTH),
        },
    })
}

/// A check run as GitHub answers it (`readWritten`).
pub fn read_written(raw: &Value) -> Result<CheckRunWritten, GitHubAppError> {
    let id = raw
        .get("id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(|| {
            GitHubAppError::Failed("GitHub did not say which check run it wrote.".to_string())
        })?;
    Ok(CheckRunWritten {
        check_run_id: id,
        html_url: raw
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

impl GitHubApp {
    /// A token that writes the checks of `repository`, or none when the installation does not
    /// grant Checks: write (GitHub answers 422 or 403) - by its name first, then, renamed since
    /// it was connected, by the id GitHub answers for the name.
    async fn check_run_token(
        &self,
        repository: ConversationRepository<'_>,
    ) -> Result<Option<InstallationToken>, GitHubAppError> {
        let permissions: serde_json::Map<String, Value> = CHECK_RUN_PERMISSIONS
            .iter()
            .map(|(name, access)| ((*name).to_string(), json!(access)))
            .collect();
        let by_name = json!({
            "permissions": permissions,
            "repositories": [repository.repository_name],
        });
        match self
            .mint_for_checks(repository.installation_id, &by_name)
            .await?
        {
            Some(MintedForChecks::Token(token)) => return Ok(Some(token)),
            Some(MintedForChecks::Refused) => return Ok(None),
            None => {}
        }
        let Some(repository_id) = self
            .find_repository_id(
                repository.installation_id,
                repository.organization_name,
                repository.repository_name,
            )
            .await?
        else {
            return Ok(None);
        };
        let by_id = json!({ "permissions": permissions, "repository_ids": [repository_id] });
        match self
            .mint_for_checks(repository.installation_id, &by_id)
            .await?
        {
            Some(MintedForChecks::Token(token)) => Ok(Some(token)),
            Some(MintedForChecks::Refused) | None => Ok(None),
        }
    }

    /// A token as `request` asks it: the token; refused for the permission (403); or none for
    /// what was named (422), which the caller tries again by id.
    async fn mint_for_checks(
        &self,
        installation_id: &str,
        request: &Value,
    ) -> Result<Option<MintedForChecks>, GitHubAppError> {
        let jwt = self.app_jwt()?;
        let url = format!(
            "{}/app/installations/{}/access_tokens",
            self.api_base,
            encode(installation_id)
        );
        let doing = format!(
            "OneUptime asked GitHub for a token that writes checks for installation {installation_id}, and"
        );
        let answer = self
            .send(
                self.http()?.post(url).bearer_auth(jwt).json(request),
                &doing,
            )
            .await?;
        match answer.status {
            404 => Err(GitHubAppError::InstallationNotFound),
            422 => Ok(None),
            403 => Ok(Some(MintedForChecks::Refused)),
            _ if answer.is_success() => answer
                .body
                .get("token")
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
                .map(|token| {
                    Some(MintedForChecks::Token(InstallationToken {
                        token: token.to_string(),
                        expires_at: None,
                    }))
                })
                .ok_or_else(|| {
                    GitHubAppError::Failed(format!(
                        "GitHub answered no token for installation {installation_id}."
                    ))
                }),
            _ => Err(GitHubAppError::Failed(format!(
                "GitHub refused a token for installation {installation_id}. {}",
                answer.describe()
            ))),
        }
    }

    /// `GitHubCheckRuns.write`: the check run written - the one named edited in place when it
    /// is on the same head, or written anew when there is none, it is gone, or it is of an older
    /// head. [`CheckRunWrite::PermissionMissing`] when the installation does not let the App
    /// write checks; anything else GitHub refuses fails, and the caller goes on without a
    /// check.
    pub async fn write_check_run(
        &self,
        repository: ConversationRepository<'_>,
        check_run_id: Option<i64>,
        check_run_head_sha: Option<&str>,
        content: &CheckRunContent,
    ) -> Result<CheckRunWrite, GitHubAppError> {
        let Some(token) = self.check_run_token(repository).await? else {
            return Ok(CheckRunWrite::PermissionMissing);
        };
        let repository_url = format!(
            "{}/repos/{}/{}",
            self.api_base,
            encode(repository.organization_name),
            encode(repository.repository_name)
        );
        let completed_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let body = build_body(content, &completed_at);
        if let (Some(check_run_id), Some(head_sha)) = (check_run_id, check_run_head_sha) {
            if check_run_id > 0 && head_sha == content.head_sha {
                let edited = self
                    .send(
                        self.http()?
                            .patch(format!("{repository_url}/check-runs/{check_run_id}"))
                            .bearer_auth(&token.token)
                            .json(&body),
                        "OneUptime asked GitHub to edit its check run, and",
                    )
                    .await?;
                if edited.is_success() {
                    return read_written(&edited.body).map(CheckRunWrite::Written);
                }
                if edited.status != 404 {
                    return Err(GitHubAppError::Failed(format!(
                        "GitHub did not edit the check run. {}",
                        edited.describe()
                    )));
                }
                // Gone: a check of the head is written anew.
            }
        }
        let mut new_body = body;
        if let Some(fields) = new_body.as_object_mut() {
            fields.insert("head_sha".to_string(), json!(content.head_sha));
        }
        let written = self
            .send(
                self.http()?
                    .post(format!("{repository_url}/check-runs"))
                    .bearer_auth(&token.token)
                    .json(&new_body),
                "OneUptime asked GitHub to write a check run, and",
            )
            .await?;
        if !written.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not write the check run. {}",
                written.describe()
            )));
        }
        read_written(&written.body).map(CheckRunWrite::Written)
    }
}

/// A token minted to write checks, or the installation's refusal of the permission.
enum MintedForChecks {
    Token(InstallationToken),
    Refused,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_held_to_its_length_on_a_whole_character() {
        assert_eq!(hold_to("short", 10), "short");
        assert_eq!(hold_to("abcdef", 4), "abc…");
        assert_eq!(hold_to("ééééé", 3), "éé…");
        assert_eq!(hold_to("", 3), "");
    }

    #[test]
    fn a_check_is_sent_done_with_its_conclusion_and_held_texts() {
        let content = CheckRunContent {
            name: "OneUptime production review".to_string(),
            head_sha: "abc".to_string(),
            conclusion: CheckRunConclusion::ActionRequired,
            title: "t".repeat(250),
            summary: "Nothing in production runs through it.".to_string(),
            details_url: "https://oneuptime.com/dashboard/p/ai-agent-tasks/r".to_string(),
            external_id: "run-1".to_string(),
        };
        let body = build_body(&content, "2026-12-18T10:00:00.000Z");
        assert_eq!(body["status"], json!("completed"));
        assert_eq!(body["conclusion"], json!("action_required"));
        assert_eq!(body["completed_at"], json!("2026-12-18T10:00:00.000Z"));
        assert_eq!(body["external_id"], json!("run-1"));
        assert_eq!(
            body["output"]["title"]
                .as_str()
                .map(|title| title.chars().count()),
            Some(200)
        );
        assert_eq!(body.get("head_sha"), None);
        for (conclusion, spelled) in [
            (CheckRunConclusion::Success, "success"),
            (CheckRunConclusion::Neutral, "neutral"),
            (CheckRunConclusion::Failure, "failure"),
        ] {
            assert_eq!(conclusion.as_str(), spelled);
        }
    }

    #[test]
    fn a_written_check_run_names_its_id() {
        assert_eq!(
            read_written(&json!({ "id": 7, "html_url": "https://github.com/a/b/runs/7" })),
            Ok(CheckRunWritten {
                check_run_id: 7,
                html_url: "https://github.com/a/b/runs/7".to_string()
            })
        );
        assert!(read_written(&json!({ "id": 0 })).is_err());
        assert!(read_written(&json!({})).is_err());
    }
}

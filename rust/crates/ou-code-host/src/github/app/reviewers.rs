//! People and teams asked to review a pull request OneUptime opened on GitHub (Node's
//! `GitHubUtil.requestPullRequestReviewers`).

use serde_json::{json, Value};

use super::conversation::ConversationRepository;
use super::{encode, GitHubApp, GitHubAppError, PULL_REQUEST_PERMISSIONS};
use crate::code_owners::CodeOwnerReviewers;

impl GitHubApp {
    /// Asks `asked` to review pull request `number` of `repository`: who was asked. GitHub
    /// refuses them all when one is no collaborator, or opened it (HTTP 422): each is then
    /// asked alone, so the others still are.
    pub async fn request_reviewers(
        &self,
        repository: ConversationRepository<'_>,
        number: i64,
        asked: &CodeOwnerReviewers,
    ) -> Result<CodeOwnerReviewers, GitHubAppError> {
        let (owner, name) = (repository.organization_name, repository.repository_name);
        let token = self
            .repository_token(
                repository.installation_id,
                owner,
                name,
                PULL_REQUEST_PERMISSIONS,
            )
            .await?;
        let url = format!(
            "{}/repos/{}/{}/pulls/{number}/requested_reviewers",
            self.api_base,
            encode(owner),
            encode(name)
        );
        let doing = "OneUptime asked GitHub for reviews of the pull request, and";
        let ask = |body: Value| {
            let request = self
                .http()
                .map(|http| http.post(&url).bearer_auth(&token).json(&body));
            async move { self.send(request?, doing).await }
        };
        let mut all = json!({});
        if !asked.reviewers.is_empty() {
            all["reviewers"] = json!(asked.reviewers);
        }
        if !asked.team_reviewers.is_empty() {
            all["team_reviewers"] = json!(asked.team_reviewers);
        }
        let answer = ask(all).await?;
        if answer.is_success() {
            return Ok(asked.clone());
        }
        if answer.status != 422 || asked.reviewers.len() + asked.team_reviewers.len() < 2 {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not ask for reviews of {owner}/{name}#{number}. {}",
                answer.describe()
            )));
        }
        let mut taken = CodeOwnerReviewers::default();
        for reviewer in &asked.reviewers {
            if ask(json!({ "reviewers": [reviewer] })).await?.is_success() {
                taken.reviewers.push(reviewer.clone());
            }
        }
        for team in &asked.team_reviewers {
            if ask(json!({ "team_reviewers": [team] })).await?.is_success() {
                taken.team_reviewers.push(team.clone());
            }
        }
        Ok(taken)
    }
}

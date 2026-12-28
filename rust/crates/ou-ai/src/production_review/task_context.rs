//! What a pull request's production review task names and keeps (Node's `CodeFixTaskContext`:
//! `ProductionReviewTaskContext`, `ReviewedPullRequest`, `CodeHostPullRequestTaskContext`, and
//! `getProductionReviewTaskContext`, `getReviewedPullRequest`,
//! `getCodeHostPullRequestTaskContext`).
//!
//! A pull request has one review task - a code-fix run of the
//! `GitHubPullRequestProductionReview` recipe - whose context names it: under `github` on GitHub,
//! under `codeHostPullRequest` on GitLab, Forgejo and Gitea. Its `productionReview` is what it
//! was asked to review and what a review keeps for the next one. Written by the server only
//! ([`super::queue`]); read as Node reads it, so a context Node wrote reads the same, and what
//! this server does not know of it is kept as it is.

use ou_code_host::kind::CodeRepositoryType;
use serde_json::{Map, Value};

use super::report::{ProductionReviewPosting, ProductionReviewTrigger};
use crate::code_fix::github_review::GitHubTaskContext;

/// The largest whole number JavaScript holds exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// A whole number JavaScript holds exactly (`Number.isSafeInteger`), at least `min`.
pub(crate) fn safe_integer(value: Option<&Value>, min: i64) -> Option<i64> {
    let value = value?;
    let number = match value.as_i64() {
        Some(number) => number,
        None => {
            let float = value.as_f64()?;
            if float.fract() != 0.0 || float.abs() > MAX_SAFE_INTEGER {
                return None;
            }
            // A whole number in JavaScript's safe range: exact as an i64.
            float as i64
        }
    };
    (number >= min && (number.unsigned_abs() as f64) <= MAX_SAFE_INTEGER).then_some(number)
}

/// The pull request a production review task is about, whichever host it is on
/// (`ReviewedPullRequest`): GitHub's from `github`, every other host's from
/// `codeHostPullRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedPullRequest {
    /// The OneUptime repository it is in.
    pub code_repository_id: String,
    pub provider: CodeRepositoryType,
    /// GitLab's merge request iid (`!12`), everyone else's number (`#12`).
    pub number: u64,
    /// Whether its branch lives in another repository.
    pub is_from_fork: bool,
    /// Its page on the host, when the task knows it.
    pub url: Option<String>,
}

/// The pull request on GitLab, Forgejo or Gitea a task names, when it names one whole
/// (`getCodeHostPullRequestTaskContext`): its repository, a host that has production reviews
/// and is not GitHub, and a number from 1.
pub fn code_host_pull_request(task_context: Option<&Value>) -> Option<&Map<String, Value>> {
    let pull_request = task_context?.get("codeHostPullRequest")?.as_object()?;
    let has_repository = pull_request
        .get("codeRepositoryId")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.trim().is_empty());
    let provider = pull_request
        .get("provider")
        .and_then(Value::as_str)
        .and_then(CodeRepositoryType::from_known)?;
    if !has_repository
        || provider == CodeRepositoryType::GitHub
        || !provider.has_production_review()
    {
        return None;
    }
    safe_integer(pull_request.get("pullRequestNumber"), 1)?;
    Some(pull_request)
}

/// `getReviewedPullRequest`: the pull request a task is about - GitHub's when `github` names a
/// pull request (`getGitHubTaskContext`), else the one `codeHostPullRequest` names - or none.
pub fn reviewed_pull_request(task_context: Option<&Value>) -> Option<ReviewedPullRequest> {
    if let Some(github) = GitHubTaskContext::read(task_context) {
        if let Some(number) = github.pull_request_number {
            let is_from_fork = task_context
                .and_then(|context| context.get("github"))
                .and_then(|github| github.get("isPullRequestFromFork"))
                .is_some_and(is_truthy);
            return Some(ReviewedPullRequest {
                code_repository_id: github.code_repository_id,
                provider: CodeRepositoryType::GitHub,
                number: u64::try_from(number).unwrap_or(0),
                is_from_fork,
                url: None,
            });
        }
    }
    let other = code_host_pull_request(task_context)?;
    let provider = other
        .get("provider")
        .and_then(Value::as_str)
        .and_then(CodeRepositoryType::from_known)?;
    let number = safe_integer(other.get("pullRequestNumber"), 1)?;
    Some(ReviewedPullRequest {
        code_repository_id: other
            .get("codeRepositoryId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        provider,
        number: u64::try_from(number).unwrap_or(0),
        is_from_fork: other.get("isPullRequestFromFork").is_some_and(is_truthy),
        url: other
            .get("pullRequestUrl")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .map(str::to_string),
    })
}

/// JavaScript's `Boolean(value)`.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A production review task's own state, `taskContext.productionReview`
/// (`ProductionReviewTaskContext`): what it was asked and what the last review kept. Kept as
/// the JSON it is, so a field this server does not know of stays as it was; read through
/// its accessors.
#[derive(Debug, Clone, PartialEq)]
pub struct ProductionReviewTaskContext(Map<String, Value>);

impl ProductionReviewTaskContext {
    /// `getProductionReviewTaskContext`: the task's review, when it is whole - a request from
    /// 1, when it was asked and the head it was asked at - and the task names its pull
    /// request ([`reviewed_pull_request`]).
    pub fn read(task_context: Option<&Value>) -> Option<Self> {
        let review = task_context?.get("productionReview")?.as_object()?;
        safe_integer(review.get("requestNumber"), 1)?;
        review.get("requestedAt")?.as_str()?;
        review.get("headSha")?.as_str()?;
        reviewed_pull_request(task_context)?;
        Some(Self(review.clone()))
    }

    /// A review's state from its fields.
    pub fn from_map(fields: Map<String, Value>) -> Self {
        Self(fields)
    }

    /// The JSON it is.
    pub fn as_map(&self) -> &Map<String, Value> {
        &self.0
    }

    /// The JSON it is, to change.
    pub fn as_map_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.0
    }

    /// The JSON it is, as a value.
    pub fn into_value(self) -> Value {
        Value::Object(self.0)
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }

    fn number(&self, key: &str) -> Option<i64> {
        safe_integer(self.0.get(key), i64::MIN + 1)
    }

    /// Bumped by every request for a review (`requestNumber`).
    pub fn request_number(&self) -> u64 {
        self.number("requestNumber")
            .and_then(|number| u64::try_from(number).ok())
            .unwrap_or(0)
    }

    /// When the latest request came (`requestedAt`).
    pub fn requested_at(&self) -> &str {
        self.text("requestedAt").unwrap_or_default()
    }

    /// The pull request's head when it was asked (`headSha`).
    pub fn head_sha(&self) -> &str {
        self.text("headSha").unwrap_or_default()
    }

    /// What started the latest request (`trigger`).
    pub fn trigger(&self) -> Option<ProductionReviewTrigger> {
        self.text("trigger").and_then(ProductionReviewTrigger::read)
    }

    /// Whether the pull request's author can write to the repository (`isAuthorTrusted`).
    pub fn is_author_trusted(&self) -> bool {
        self.0.get("isAuthorTrusted").is_some_and(is_truthy)
    }

    /// The one comment the review keeps on the pull request (`commentId`).
    pub fn comment_id(&self) -> Option<i64> {
        self.number("commentId").filter(|id| *id != 0)
    }

    /// What that comment showed (`commentPosting`).
    pub fn comment_posting(&self) -> Option<ProductionReviewPosting> {
        self.text("commentPosting")
            .and_then(ProductionReviewPosting::read)
    }

    /// GitHub only: the check run the review wrote, and the head it is on.
    pub fn check_run_id(&self) -> Option<i64> {
        self.number("checkRunId").filter(|id| *id != 0)
    }

    pub fn check_run_head_sha(&self) -> Option<&str> {
        self.text("checkRunHeadSha")
    }

    /// The UTC day OneUptime AI's reads of this pull request are counted for, and how many.
    pub fn ai_read_day(&self) -> Option<&str> {
        self.text("aiReadDay")
    }

    pub fn ai_reads_today(&self) -> u64 {
        self.number("aiReadsToday")
            .and_then(|number| u64::try_from(number).ok())
            .unwrap_or(0)
    }

    /// The input of OneUptime AI's last read (`aiInputHash`), and of its Sensitive data read.
    pub fn ai_input_hash(&self) -> Option<&str> {
        self.text("aiInputHash")
    }

    pub fn sensitive_data_ai_input_hash(&self) -> Option<&str> {
        self.text("sensitiveDataAiInputHash")
    }

    /// Every leak a review of this pull request posted (`caughtLeaks`), as kept.
    pub fn caught_leaks(&self) -> Option<&Value> {
        self.0.get("caughtLeaks")
    }

    /// The leaks whose suggested change was posted on its line (`suggestedLeakKeys`).
    pub fn suggested_leak_keys(&self) -> Vec<String> {
        self.0
            .get("suggestedLeakKeys")
            .and_then(Value::as_array)
            .map(|keys| {
                keys.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Attempts at the latest request that failed (`failedAttempts`).
    pub fn failed_attempts(&self) -> u64 {
        self.number("failedAttempts")
            .and_then(|number| u64::try_from(number).ok())
            .unwrap_or(0)
    }

    /// The pull request's own opt-in for the SLO freeze check (`enforceSloDeployFreeze`):
    /// `true`, `"action_required"` or `"failure"`.
    pub fn enforce_slo_deploy_freeze(&self) -> Option<&Value> {
        self.0.get("enforceSloDeployFreeze")
    }

    /// The login that pushed or asked (`requestedByLogin`).
    pub fn requested_by_login(&self) -> Option<&str> {
        self.text("requestedByLogin")
    }
}

/// What a finished review keeps of itself for the next one (`ProductionReviewContextUpdate`):
/// each field that is set is written over the task's review, the rest left as they were.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProductionReviewContextUpdate {
    pub comment_id: Option<i64>,
    pub comment_url: Option<String>,
    pub comment_posting: Option<ProductionReviewPosting>,
    pub reviewed_head_sha: Option<String>,
    pub check_run_id: Option<i64>,
    pub check_run_head_sha: Option<String>,
    pub ai_read_day: Option<String>,
    pub ai_reads_today: Option<u64>,
    pub ai_input_hash: Option<String>,
    pub sensitive_data_ai_input_hash: Option<String>,
    pub caught_leaks: Option<Value>,
    pub suggested_leak_keys: Option<Vec<String>>,
}

impl ProductionReviewContextUpdate {
    /// Its set fields under Node's keys (`definedFields`).
    pub fn defined_fields(&self) -> Map<String, Value> {
        let mut fields = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                fields.insert(key.to_string(), value);
            }
        };
        put("commentId", self.comment_id.map(Value::from));
        put("commentUrl", self.comment_url.clone().map(Value::from));
        put(
            "commentPosting",
            self.comment_posting
                .map(|posting| Value::from(posting.as_str())),
        );
        put(
            "reviewedHeadSha",
            self.reviewed_head_sha.clone().map(Value::from),
        );
        put("checkRunId", self.check_run_id.map(Value::from));
        put(
            "checkRunHeadSha",
            self.check_run_head_sha.clone().map(Value::from),
        );
        put("aiReadDay", self.ai_read_day.clone().map(Value::from));
        put("aiReadsToday", self.ai_reads_today.map(Value::from));
        put("aiInputHash", self.ai_input_hash.clone().map(Value::from));
        put(
            "sensitiveDataAiInputHash",
            self.sensitive_data_ai_input_hash.clone().map(Value::from),
        );
        put("caughtLeaks", self.caught_leaks.clone());
        put(
            "suggestedLeakKeys",
            self.suggested_leak_keys
                .clone()
                .map(|keys| Value::from(keys.into_iter().map(Value::from).collect::<Vec<_>>())),
        );
        fields
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn github(fields: Value) -> Value {
        let mut github = json!({
            "codeRepositoryId": "repo-1",
            "installationId": "42",
            "organizationName": "acme",
            "repositoryName": "shop",
            "commandType": "ProductionReview",
            "instruction": ""
        });
        if let (Some(github), Some(fields)) = (github.as_object_mut(), fields.as_object()) {
            github.extend(fields.clone());
        }
        github
    }

    #[test]
    fn a_github_pull_request_is_read_from_github_and_any_other_hosts_from_its_own_key() {
        let context = json!({ "github": github(json!({ "pullRequestNumber": 7, "isPullRequestFromFork": true })) });
        assert_eq!(
            reviewed_pull_request(Some(&context)),
            Some(ReviewedPullRequest {
                code_repository_id: "repo-1".to_string(),
                provider: CodeRepositoryType::GitHub,
                number: 7,
                is_from_fork: true,
                url: None,
            })
        );
        // An issue is no pull request, and one naming both is none.
        let issue = json!({ "github": github(json!({ "issueNumber": 7 })) });
        assert_eq!(reviewed_pull_request(Some(&issue)), None);
        let both = json!({ "github": github(json!({ "issueNumber": 7, "pullRequestNumber": 8 })) });
        assert_eq!(reviewed_pull_request(Some(&both)), None);

        let gitlab = json!({ "codeHostPullRequest": {
            "codeRepositoryId": "repo-2", "provider": "GitLab", "pullRequestNumber": 12,
            "pullRequestUrl": "https://gitlab.example.com/acme/shop/-/merge_requests/12"
        }});
        assert_eq!(
            reviewed_pull_request(Some(&gitlab)),
            Some(ReviewedPullRequest {
                code_repository_id: "repo-2".to_string(),
                provider: CodeRepositoryType::GitLab,
                number: 12,
                is_from_fork: false,
                url: Some("https://gitlab.example.com/acme/shop/-/merge_requests/12".to_string()),
            })
        );
        // GitHub, a plain Git server, an unknown host, no repository or no number from 1:
        // none.
        for other in [
            json!({ "codeRepositoryId": "r", "provider": "GitHub", "pullRequestNumber": 1 }),
            json!({ "codeRepositoryId": "r", "provider": "Git", "pullRequestNumber": 1 }),
            json!({ "codeRepositoryId": "r", "provider": "Bitbucket", "pullRequestNumber": 1 }),
            json!({ "codeRepositoryId": " ", "provider": "Forgejo", "pullRequestNumber": 1 }),
            json!({ "codeRepositoryId": "r", "provider": "Forgejo", "pullRequestNumber": 0 }),
            json!({ "codeRepositoryId": "r", "provider": "Forgejo", "pullRequestNumber": 1.5 }),
            json!({ "codeRepositoryId": "r", "provider": "Forgejo", "pullRequestNumber": "1" }),
        ] {
            let context = json!({ "codeHostPullRequest": other });
            assert_eq!(reviewed_pull_request(Some(&context)), None, "{other}");
        }
        assert_eq!(reviewed_pull_request(None), None);
    }

    #[test]
    fn a_review_is_read_only_whole_and_on_a_pull_request() {
        let review = json!({
            "requestNumber": 3, "requestedAt": "2026-12-18T10:00:00.000Z", "headSha": "abc",
            "trigger": "PullRequestChanged", "isAuthorTrusted": true, "commentId": 99,
            "commentPosting": "Link", "checkRunId": 5, "checkRunHeadSha": "abc",
            "aiReadDay": "2026-12-18", "aiReadsToday": 2, "aiInputHash": "h1",
            "suggestedLeakKeys": ["k1", 3, "k2"], "failedAttempts": 1,
            "enforceSloDeployFreeze": "failure", "somethingNew": { "kept": true }
        });
        let context = json!({
            "github": github(json!({ "pullRequestNumber": 7 })),
            "productionReview": review
        });
        let read = ProductionReviewTaskContext::read(Some(&context));
        assert!(read.is_some(), "a whole review reads");
        let Some(read) = read else {
            return;
        };
        assert_eq!(read.request_number(), 3);
        assert_eq!(read.requested_at(), "2026-12-18T10:00:00.000Z");
        assert_eq!(read.head_sha(), "abc");
        assert_eq!(
            read.trigger(),
            Some(ProductionReviewTrigger::PullRequestChanged)
        );
        assert!(read.is_author_trusted());
        assert_eq!(read.comment_id(), Some(99));
        assert_eq!(read.comment_posting(), Some(ProductionReviewPosting::Link));
        assert_eq!(read.check_run_id(), Some(5));
        assert_eq!(read.check_run_head_sha(), Some("abc"));
        assert_eq!(read.ai_read_day(), Some("2026-12-18"));
        assert_eq!(read.ai_reads_today(), 2);
        assert_eq!(read.ai_input_hash(), Some("h1"));
        assert_eq!(read.suggested_leak_keys(), ["k1", "k2"]);
        assert_eq!(read.failed_attempts(), 1);
        assert_eq!(read.enforce_slo_deploy_freeze(), Some(&json!("failure")));
        assert_eq!(
            read.as_map().get("somethingNew"),
            Some(&json!({ "kept": true }))
        );

        for broken in [
            json!({ "requestNumber": 0, "requestedAt": "t", "headSha": "a" }),
            json!({ "requestNumber": 1, "headSha": "a" }),
            json!({ "requestNumber": 1, "requestedAt": "t" }),
            json!({ "requestNumber": "1", "requestedAt": "t", "headSha": "a" }),
        ] {
            let context = json!({
                "github": github(json!({ "pullRequestNumber": 7 })),
                "productionReview": broken
            });
            assert_eq!(ProductionReviewTaskContext::read(Some(&context)), None);
        }
        // A review of no pull request is none.
        let no_pull_request = json!({
            "productionReview": { "requestNumber": 1, "requestedAt": "t", "headSha": "a" }
        });
        assert_eq!(
            ProductionReviewTaskContext::read(Some(&no_pull_request)),
            None
        );
    }

    #[test]
    fn an_update_writes_only_what_it_sets_under_nodes_keys() {
        let update = ProductionReviewContextUpdate {
            comment_id: Some(12),
            comment_posting: Some(ProductionReviewPosting::Review),
            reviewed_head_sha: Some("def".to_string()),
            ai_reads_today: Some(1),
            suggested_leak_keys: Some(vec!["k".to_string()]),
            ..ProductionReviewContextUpdate::default()
        };
        assert_eq!(
            Value::Object(update.defined_fields()),
            json!({
                "commentId": 12,
                "commentPosting": "Review",
                "reviewedHeadSha": "def",
                "aiReadsToday": 1,
                "suggestedLeakKeys": ["k"]
            })
        );
        assert!(ProductionReviewContextUpdate::default()
            .defined_fields()
            .is_empty());
    }
}

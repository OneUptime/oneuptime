//! AI SRE - "Fix with AI" from the Profiler (Node's `ProfileFixTaskTrigger` and
//! `Utils/Suggestions/ProfileFixSuggestion`): a hot function of a service's own code becomes a
//! Code task in the repository that holds it, with the profile as its evidence.
//!
//! The Profiler's function panel asks first ([`suggestion`],
//! `POST /ai-investigation/profile-fix-suggestion`) and draws only what the answer says; the
//! create route ([`create_fix_task`]) checks the very same things, in the same order, so the
//! panel never offers a fix that is then refused:
//!
//! 1. the project's one AI switch;
//! 2. the profile, read under the person's own read scope: is the function worth a fix
//!    ([`profile_fix_reason`]: the application's own code, a real share of the time, or a share
//!    that grew)?
//! 3. a task for this function already on its way ([`Problem::of_profile_function`]);
//! 4. a repository: the one the function's file is found in, or - when none holds it for
//!    certain - the ones the person can ask in, to pick from; none connected at all is a set-up
//!    step;
//! 5. what Code's gate says for that repository (the plan, the credits, the daily limit, a
//!    Runner, permission to ask).
//!
//! The task is an ordinary Code request, so it shows in Code as a conversation the person can
//! follow, reply in and stop, and any Runner that takes Code requests can work it. Its context
//! is a Profile item read now: telemetry expires, and the conversation must show what the AI was
//! given.
//!
//! OneUptime starts the same task on its own for a slow-code finding of the Profiles product,
//! when its AI rules say so ([`start_on_its_own`], Node's `ProfileInsightFix`), with the
//! finding's profile as its evidence.

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps};
use ou_telemetry::inventory::js::js_number_value;
use ou_telemetry::profile_frames::FrameOrigin;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::on_its_way::{find_turn_on_its_way, Problem};
use super::profile_evidence::{
    format_share, read_function, with_commas, ProfileCategory, ProfileFunctionAsk,
    ProfileFunctionEvidence, ProfileWindow,
};
use super::subject_run::{has_connected_repository, is_ai_enabled};
use super::suggested_fixes::SuggestedFixes;
use super::suggestion::{code_fix_offer, Offer, OfferInput};
use super::telemetry_ai_fix::{link_insight, LaneFinding};
use super::telemetry_ai_routing::{daily_share_skip, repository_to_fix_in, AutomaticFix, FixSkip};
use crate::ai_rules::TelemetryWork;
use crate::code_task::access::{select_of, table, text_at, Repository};
use crate::code_task::context::{ContextBuilder, ContextInput, ProfileInput, ProfileWindowInput};
use crate::code_task::gate::Blocker;
use crate::code_task::{
    match_frames, normalize_path, read_message, start_task, CodeTaskApiState, Frame, StartedTask,
    TurnLinks,
};
use crate::governance::AI_DISABLED_MESSAGE;

/// The least own-code share of the window a function must take, in percent
/// (`PROFILE_FIX_MIN_OWN_SHARE_PERCENT`).
pub const PROFILE_FIX_MIN_OWN_SHARE_PERCENT: f64 = 5.0;

/// The least growth of that share between two windows, in percentage points, for a regression
/// to be worth a fix while it is still small (`PROFILE_FIX_MIN_GROWTH_POINTS`).
pub const PROFILE_FIX_MIN_GROWTH_POINTS: f64 = 3.0;

/// The fewest samples of the function (`PROFILE_FIX_MIN_FUNCTION_SAMPLES`), and of its whole
/// window (`PROFILE_FIX_MIN_WINDOW_SAMPLES`).
pub const PROFILE_FIX_MIN_FUNCTION_SAMPLES: f64 = 20.0;
pub const PROFILE_FIX_MIN_WINDOW_SAMPLES: f64 = 100.0;

/// The kinds of profile whose hot functions are work to make lighter
/// (`PROFILE_FIX_CATEGORIES`): a goroutine count is a snapshot of where goroutines wait, not
/// work to make faster.
const PROFILE_FIX_CATEGORIES: [ProfileCategory; 5] = [
    ProfileCategory::Cpu,
    ProfileCategory::Wall,
    ProfileCategory::Memory,
    ProfileCategory::Allocations,
    ProfileCategory::Locks,
];

/// `PROFILE_NOT_WORTH_FIXING_MESSAGE`: the refusal when the rule says no, in the words the docs
/// use. The panel never offers the button then, so people only meet it through the API.
pub const PROFILE_NOT_WORTH_FIXING_MESSAGE: &str = "This function is not worth an AI fix. Fix with AI acts on the application's own code that takes at least 5% of the profile's time or memory, or whose share grew by 3 points or more since the window it is compared with, in a window of at least 100 samples.";

/// `PROFILE_FIX_ALREADY_RUNNING_MESSAGE`.
pub const PROFILE_FIX_ALREADY_RUNNING_MESSAGE: &str =
    "OneUptime AI is already working on this function. Follow it in Code.";

/// `PROFILE_FIX_PICK_REPOSITORY_MESSAGE`.
pub const PROFILE_FIX_PICK_REPOSITORY_MESSAGE: &str = "Pick the repository that holds this code.";

/// `PROFILE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE`.
pub const PROFILE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE: &str =
    "That repository is not connected, or you cannot ask AI to work in it.";

/// `PROFILE_FIX_INSIGHT_NOT_FOUND_MESSAGE`.
pub const PROFILE_FIX_INSIGHT_NOT_FOUND_MESSAGE: &str =
    "That finding is not one of this project's slow code findings.";

/// `PROFILE_FIX_INSIGHT_HAS_FIX_MESSAGE`.
pub const PROFILE_FIX_INSIGHT_HAS_FIX_MESSAGE: &str =
    "A pull request was already asked for this finding. Follow it from the finding.";

/// `CONNECT_A_REPOSITORY_MESSAGE`: the set-up step when no repository is connected.
pub const CONNECT_A_REPOSITORY_MESSAGE: &str = "Connect the GitHub repository that holds this code, so OneUptime AI can open a pull request in it.";

/// What a click is told when no repository whose code OneUptime reads holds the function.
pub const NO_LOCATABLE_REPOSITORY_MESSAGE: &str = "No connected repository whose code OneUptime reads holds this code. Connect it in Code: GitHub, GitLab, Forgejo and Gitea repositories are read.";

/// What the profile says about one function, as the rule reads it (`ProfileHotspotEvidence`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileHotspotEvidence {
    /// The kind of profile read; none for a raw type of no kind ("other").
    pub category: Option<ProfileCategory>,
    /// The function is the application's own code.
    pub is_own_code: bool,
    /// Own-code time as a share of the window, 0 to 100.
    pub own_share: f64,
    /// The same share in the window it is compared with, when there is one.
    pub own_share_before: Option<f64>,
    /// Samples through the function.
    pub function_sample_count: f64,
    /// Samples in the window.
    pub window_sample_count: f64,
}

impl ProfileHotspotEvidence {
    /// As the panel reads it.
    pub fn to_json(&self) -> Value {
        let mut evidence = Map::from_iter([
            (
                "category".to_string(),
                json!(self.category.map_or("other", ProfileCategory::as_str)),
            ),
            ("isOwnCode".to_string(), json!(self.is_own_code)),
            ("ownShare".to_string(), js_number_value(self.own_share)),
            (
                "functionSampleCount".to_string(),
                js_number_value(self.function_sample_count),
            ),
            (
                "windowSampleCount".to_string(),
                js_number_value(self.window_sample_count),
            ),
        ]);
        if let Some(before) = self.own_share_before {
            evidence.insert("ownShareBefore".to_string(), js_number_value(before));
        }
        Value::Object(evidence)
    }
}

/// Why a function is worth a fix (`ProfileFixReason`): it is hot, or it got hotter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileFixReason {
    /// Its share of the window is large.
    Hot,
    /// Its share grew since the window it is compared with.
    Grew,
}

impl ProfileFixReason {
    /// As the wire writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hot => "Hot",
            Self::Grew => "Grew",
        }
    }
}

/// `getProfileFixReason`: why the function is worth a fix, or none. Growth is named first:
/// "this got slower after the deploy" is the more useful thing to tell the AI.
pub fn profile_fix_reason(evidence: &ProfileHotspotEvidence) -> Option<ProfileFixReason> {
    let is_fixable_kind = evidence
        .category
        .is_some_and(|category| PROFILE_FIX_CATEGORIES.contains(&category));
    if !evidence.is_own_code || !is_fixable_kind {
        return None;
    }
    if !evidence.own_share.is_finite()
        || !evidence.function_sample_count.is_finite()
        || !evidence.window_sample_count.is_finite()
    {
        return None;
    }
    if evidence.function_sample_count < PROFILE_FIX_MIN_FUNCTION_SAMPLES
        || evidence.window_sample_count < PROFILE_FIX_MIN_WINDOW_SAMPLES
    {
        return None;
    }
    let grew = evidence
        .own_share_before
        .filter(|before| before.is_finite())
        .is_some_and(|before| evidence.own_share - before >= PROFILE_FIX_MIN_GROWTH_POINTS);
    if grew {
        return Some(ProfileFixReason::Grew);
    }
    (evidence.own_share >= PROFILE_FIX_MIN_OWN_SHARE_PERCENT).then_some(ProfileFixReason::Hot)
}

/// What stands between the person and the fix, as a set-up step (`ProfileFixBlocker`): its
/// type and Code's own sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileFixBlocker {
    /// `CodeTaskBlockerType`.
    pub kind: String,
    /// What to do about it.
    pub message: String,
}

impl ProfileFixBlocker {
    fn of(blocker: &Blocker) -> Self {
        Self {
            kind: blocker.kind.to_string(),
            message: blocker.message.clone(),
        }
    }
}

/// What the offer is decided from (`ProfileFixOfferInput`).
#[derive(Debug, Clone)]
pub struct ProfileFixOfferInput<'a> {
    /// What the profile says about the function.
    pub evidence: &'a ProfileHotspotEvidence,
    /// The project has AI on.
    pub is_ai_enabled: bool,
    /// A Code task for this function is already queued or running.
    pub has_active_fix: bool,
    /// The project has a repository a pull request can be opened in.
    pub has_connected_repository: bool,
    /// What Code's gate says for the repository the fix would be asked in.
    pub blocker: Option<ProfileFixBlocker>,
}

/// The offer, why, and the step in the way (`ProfileFixOffer`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileFixOffer {
    /// What the panel offers.
    pub offer: Offer,
    /// Why the function is worth a fix.
    pub reason: Option<ProfileFixReason>,
    /// SetUp: the step.
    pub blocker: Option<ProfileFixBlocker>,
}

/// `getProfileFixOffer`: the shared code-fix decision (AI off -> nothing; a fix on its way -> a
/// link to it; no repository -> a quiet link to connect one, the hotspot being the evidence on
/// screen), and a Code blocker as a set-up step in Code's own words - but none for a person who
/// may not ask in the repository, whom nothing here would let start the fix.
pub fn profile_fix_offer(input: ProfileFixOfferInput<'_>) -> ProfileFixOffer {
    let reason = profile_fix_reason(input.evidence);
    let offer = code_fix_offer(OfferInput {
        is_ai_enabled: input.is_ai_enabled,
        applies: reason.is_some(),
        has_active_fix: input.has_active_fix,
        has_connected_repository: input.has_connected_repository,
        // The hotspot is on screen: worth a quiet "connect a repository" link.
        is_backed_by_evidence: true,
        ..OfferInput::default()
    });
    let nothing = ProfileFixOffer {
        offer: Offer::None,
        reason: None,
        blocker: None,
    };
    match (offer, input.blocker) {
        (Offer::None, _) => nothing,
        (Offer::SetUp, _) => ProfileFixOffer {
            offer,
            reason,
            blocker: Some(ProfileFixBlocker {
                kind: "RepositoryNotConnected".to_string(),
                message: CONNECT_A_REPOSITORY_MESSAGE.to_string(),
            }),
        },
        (Offer::Act, Some(blocker)) if blocker.kind == "NoPermission" => nothing,
        (Offer::Act, Some(blocker)) => ProfileFixOffer {
            offer: Offer::SetUp,
            reason,
            blocker: Some(blocker),
        },
        (offer, _) => ProfileFixOffer {
            offer,
            reason,
            blocker: None,
        },
    }
}

/// A repository a fix can be asked in (`ProfileFixRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileFixRepository {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
}

impl ProfileFixRepository {
    fn of(repository: &Repository) -> Self {
        Self {
            id: repository.id,
            name: repository
                .name
                .clone()
                .or_else(|| repository.repository_name.clone())
                .unwrap_or_default(),
        }
    }

    fn to_json(&self) -> Value {
        json!({ "id": self.id.to_string(), "name": self.name })
    }
}

/// What `POST /ai-investigation/profile-fix-suggestion` answers and the function panel reads
/// (`ProfileFixSuggestion`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileFixSuggestion {
    /// What the panel offers, why, and the step in the way.
    pub offer: ProfileFixOffer,
    /// What the profile says about the function.
    pub evidence: Option<ProfileHotspotEvidence>,
    /// The repository the function's file was found in, when one was: the fix is asked there.
    pub repository: Option<ProfileFixRepository>,
    /// When no repository holds the file for certain: those the person can ask in, to pick
    /// from.
    pub repositories: Vec<ProfileFixRepository>,
    /// InProgress: the Code task already working on the function.
    pub task_id: Option<Uuid>,
    /// InProgress, in a task the person may not read: a fix is there, and nothing of it shows.
    pub is_hidden: bool,
}

impl ProfileFixSuggestion {
    /// `NO_PROFILE_FIX_SUGGESTION`.
    pub fn none() -> Self {
        Self {
            offer: ProfileFixOffer {
                offer: Offer::None,
                reason: None,
                blocker: None,
            },
            evidence: None,
            repository: None,
            repositories: Vec::new(),
            task_id: None,
            is_hidden: false,
        }
    }

    /// `profileFixSuggestionToJSON`.
    pub fn to_json(&self) -> Value {
        let mut answer = Map::from_iter([
            ("offer".to_string(), json!(self.offer.offer.as_str())),
            (
                "reason".to_string(),
                json!(self.offer.reason.map(ProfileFixReason::as_str)),
            ),
            (
                "blocker".to_string(),
                self.offer.blocker.as_ref().map_or(
                    Value::Null,
                    |blocker| json!({ "type": blocker.kind, "message": blocker.message }),
                ),
            ),
            (
                "evidence".to_string(),
                self.evidence
                    .as_ref()
                    .map_or(Value::Null, ProfileHotspotEvidence::to_json),
            ),
            (
                "repository".to_string(),
                self.repository
                    .as_ref()
                    .map_or(Value::Null, ProfileFixRepository::to_json),
            ),
            (
                "repositories".to_string(),
                Value::Array(
                    self.repositories
                        .iter()
                        .map(ProfileFixRepository::to_json)
                        .collect(),
                ),
            ),
            (
                "taskId".to_string(),
                json!(self
                    .task_id
                    .filter(|_| !self.is_hidden)
                    .map(|id| id.to_string())),
            ),
        ]);
        if self.is_hidden {
            answer.insert("isHidden".to_string(), json!(true));
        }
        Value::Object(answer)
    }
}

/// What both profile-fix routes read (`ProfileFixRequest`): the function of the service, its
/// file, the kind of profile and the window, and the window the Profiler compared it with.
#[derive(Debug, Clone)]
pub struct ProfileFixRequest<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The person, their permissions pinned to the project.
    pub person: &'a InteractionProps,
    /// The service (or host, or cluster) whose profiles are read.
    pub service_id: Uuid,
    /// The function.
    pub function_name: &'a str,
    /// Its file, as the profile shows it ("" for a bare frame).
    pub file_name: &'a str,
    /// A kind ("cpu", "memory", ...) or one raw type: CPU time by default.
    pub profile_type: Option<&'a str>,
    /// The window.
    pub window: ProfileWindow,
    /// The window the Profiler compared it with, when it did.
    pub before_window: Option<ProfileWindow>,
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("a profile's fix could not be decided: {error}"))
}

/// `readEvidence`: the function's profile, under the person's own read scope, and what the fix
/// rule reads of it. None when the window holds no profile of the kind, or the function took no
/// time there.
async fn read_evidence(
    fixes: &SuggestedFixes,
    request: &ProfileFixRequest<'_>,
) -> Result<Option<(ProfileFunctionEvidence, ProfileHotspotEvidence)>, DbError> {
    let telemetry = fixes
        .telemetry()
        .ok_or_else(|| DbError::Database("This server reads no profile for a fix.".to_string()))?;
    let ask = ProfileFunctionAsk {
        service_id: request.service_id,
        function_name: request.function_name,
        file_name: Some(request.file_name),
        profile_type: request.profile_type,
        window: request.window,
        before_window: request.before_window,
    };
    let Some(evidence) =
        read_function(&**telemetry, request.person, request.project_id, &ask).await?
    else {
        return Ok(None);
    };
    let hotspot = ProfileHotspotEvidence {
        category: evidence.kind.category,
        is_own_code: evidence.origin == FrameOrigin::Own,
        own_share: evidence.own_share,
        own_share_before: evidence.before.as_ref().map(|before| before.own_share),
        function_sample_count: evidence.sample_count,
        window_sample_count: evidence.window_sample_count,
    };
    Ok(Some((evidence, hotspot)))
}

/// `findActiveTaskId`: the Code task already working on the function - a request whose context
/// names it, with a turn queued or running, by the rule every fix holds to.
async fn active_task_id(
    pool: &PgPool,
    request: &ProfileFixRequest<'_>,
) -> Result<Option<Uuid>, DbError> {
    let problem =
        Problem::of_profile_function(request.service_id, request.function_name, request.file_name);
    let mut connection = pool.acquire().await.map_err(failed)?;
    let turn = find_turn_on_its_way(&mut connection, request.project_id, &problem)
        .await
        .map_err(failed)?;
    Ok(turn.map(|turn| turn.task_id()))
}

/// `locateRepository`: the repository among `repositories` whose files hold the function's
/// file for certain. A library's or the runtime's file is in none, and nothing is read for it.
async fn locate_repository(
    code: &CodeTaskApiState,
    project_id: Uuid,
    evidence: &ProfileFunctionEvidence,
    repositories: &[Repository],
) -> Option<Repository> {
    if evidence.file_name.is_empty()
        || normalize_path(&evidence.file_name).is_none()
        || repositories.is_empty()
    {
        return None;
    }
    let read = code
        .read_trees(project_id, repositories.to_vec(), None)
        .await;
    let frame = Frame {
        file_name: evidence.file_name.clone(),
        line_number: evidence.line_number.max(0.0).floor() as i64,
    };
    let links = match_frames(&[frame], &read, false);
    let found = links.first()?.get("repositoryId")?.as_str()?;
    repositories
        .iter()
        .find(|repository| repository.id.to_string() == found)
        .cloned()
}

/// `filterAskable`: those of `repositories` the person may ask AI to work in, in their order -
/// asked of all of them at once (`CodeTaskAccess.keepAskableRepositories`).
async fn keep_askable(
    code: &CodeTaskApiState,
    request: &ProfileFixRequest<'_>,
    repositories: Vec<Repository>,
) -> Result<Vec<Repository>, DbError> {
    let ids: Vec<Uuid> = repositories
        .iter()
        .map(|repository| repository.id)
        .collect();
    let askable = code
        .access(request.person, request.project_id)
        .askable_repository_ids(&ids)
        .await?;
    Ok(repositories
        .into_iter()
        .filter(|repository| askable.contains(&repository.id))
        .collect())
}

/// `getSuggestion`: what the function panel offers for the function, decided by the gates the
/// create route enforces, in the same order. A function the person may not read in their
/// services, or that took no time, has nothing to suggest.
pub async fn suggestion(
    fixes: &SuggestedFixes,
    request: &ProfileFixRequest<'_>,
) -> Result<ProfileFixSuggestion, DbError> {
    let (db, pool) = (fixes.db(), fixes.pool());
    if !is_ai_enabled(pool, request.project_id).await? {
        return Ok(ProfileFixSuggestion::none());
    }
    let Some((evidence, hotspot)) = read_evidence(fixes, request).await? else {
        return Ok(ProfileFixSuggestion::none());
    };
    if profile_fix_reason(&hotspot).is_none() {
        return Ok(ProfileFixSuggestion::none());
    }
    if let Some(task_id) = active_task_id(pool, request).await? {
        let offer = profile_fix_offer(ProfileFixOfferInput {
            evidence: &hotspot,
            is_ai_enabled: true,
            has_active_fix: true,
            has_connected_repository: true,
            blocker: None,
        });
        // The task is read as its own page reads it, for the person: one they may not read is
        // there - so no second fix is offered - and nothing of it, not even the link to it.
        let is_hidden = !fixes
            .runs(request.project_id)
            .readable_ids(&[task_id], request.person)
            .await?
            .contains(&task_id);
        return Ok(ProfileFixSuggestion {
            offer,
            evidence: Some(hotspot),
            task_id: (!is_hidden).then_some(task_id),
            is_hidden,
            ..ProfileFixSuggestion::none()
        });
    }
    let code = fixes.code();
    let locatable = code
        .locatable_repositories(request.person, request.project_id)
        .await?;
    if locatable.is_empty() {
        // Repositories are connected, but none the person may read: nothing they could do here
        // would start the fix.
        if has_connected_repository(db, pool, request.project_id, None).await? {
            return Ok(ProfileFixSuggestion::none());
        }
        let offer = profile_fix_offer(ProfileFixOfferInput {
            evidence: &hotspot,
            is_ai_enabled: true,
            has_active_fix: false,
            has_connected_repository: false,
            blocker: None,
        });
        return Ok(ProfileFixSuggestion {
            offer,
            evidence: Some(hotspot),
            ..ProfileFixSuggestion::none()
        });
    }
    let located = locate_repository(code, request.project_id, &evidence, &locatable).await;
    let is_located = located.is_some();
    let candidates = located.map_or(locatable, |located| vec![located]);
    let askable = keep_askable(code, request, candidates).await?;
    // The person may not ask AI in the repository that holds the code.
    let Some(first) = askable.first() else {
        return Ok(ProfileFixSuggestion::none());
    };
    let blocker = code
        .gate()
        .blocker(request.person, request.project_id, Some(first), true)
        .await;
    let offer = profile_fix_offer(ProfileFixOfferInput {
        evidence: &hotspot,
        is_ai_enabled: true,
        has_active_fix: false,
        has_connected_repository: true,
        blocker: blocker.as_ref().map(ProfileFixBlocker::of),
    });
    if offer.offer == Offer::None {
        return Ok(ProfileFixSuggestion::none());
    }
    Ok(ProfileFixSuggestion {
        offer,
        evidence: Some(hotspot),
        repository: is_located.then(|| ProfileFixRepository::of(first)),
        repositories: match is_located {
            true => Vec::new(),
            false => askable.iter().map(ProfileFixRepository::of).collect(),
        },
        task_id: None,
        is_hidden: false,
    })
}

/// What a person's click on "Fix with AI" asks, beside the function (`createFixTask`'s data).
#[derive(Debug, Clone)]
pub struct ProfileFixAsked<'a> {
    /// The function, its window and who asks.
    pub request: ProfileFixRequest<'a>,
    /// Who clicked.
    pub user_id: Uuid,
    /// What they sent, when they edited the request.
    pub message: Option<&'a str>,
    /// The repository they picked, when none was found for certain.
    pub picked_repository_id: Option<Uuid>,
    /// The slow-code finding they asked from, when they did: the task names it, and it links
    /// the task.
    pub insight_id: Option<Uuid>,
}

/// `assertInsightOffersFix`: the finding a fix is asked from is one of the project's slow-code
/// findings the person may read, with no fix linked yet.
async fn assert_insight_offers_fix(
    fixes: &SuggestedFixes,
    project_id: Uuid,
    insight_id: Uuid,
    person: &InteractionProps,
) -> Result<(), DbError> {
    let query = Map::from_iter([
        ("_id".to_string(), json!(insight_id.to_string())),
        ("projectId".to_string(), json!(project_id.to_string())),
        ("insightType".to_string(), json!("ProfileHotspot")),
    ]);
    let found = fixes
        .db()
        .find_by(
            table("AIInsight")?,
            query,
            Some(&select_of(&["_id", "fixAiRunId"])),
            None,
            0,
            1,
            person,
            false,
        )
        .await?;
    let Some(insight) = found.rows.first() else {
        return Err(bad(PROFILE_FIX_INSIGHT_NOT_FOUND_MESSAGE));
    };
    let has_fix = insight
        .get("fixAiRunId")
        .is_some_and(|fix| !fix.is_null() && fix.as_str() != Some(""));
    if has_fix {
        return Err(bad(PROFILE_FIX_INSIGHT_HAS_FIX_MESSAGE));
    }
    Ok(())
}

/// The service's name, when the person may read it (`getServiceName`).
async fn service_name(fixes: &SuggestedFixes, request: &ProfileFixRequest<'_>) -> Option<String> {
    let query = Map::from_iter([
        ("_id".to_string(), json!(request.service_id.to_string())),
        (
            "projectId".to_string(),
            json!(request.project_id.to_string()),
        ),
    ]);
    let found = fixes
        .db()
        .find_by(
            table("Service").ok()?,
            query,
            Some(&select_of(&["_id", "name"])),
            None,
            0,
            1,
            request.person,
            false,
        )
        .await
        .ok()?;
    found
        .rows
        .first()
        .and_then(|row| text_at(row, "name"))
        .filter(|name| !name.is_empty())
}

/// `createFixTask`: starts the fix - a Code task in the function's repository, asking AI to make
/// it lighter, with the profile as its context - and answers the task. Every gate of
/// [`suggestion`] is checked again; each refusal says which.
pub async fn create_fix_task(
    fixes: &SuggestedFixes,
    asked: ProfileFixAsked<'_>,
) -> Result<Uuid, DbError> {
    let request = &asked.request;
    let (project_id, person) = (request.project_id, request.person);
    // The project's one AI switch, before the profile is read.
    if !is_ai_enabled(fixes.pool(), project_id).await? {
        return Err(bad(AI_DISABLED_MESSAGE));
    }
    if let Some(insight_id) = asked.insight_id {
        assert_insight_offers_fix(fixes, project_id, insight_id, person).await?;
    }
    let read = read_evidence(fixes, request).await?;
    let worth_fixing =
        read.and_then(|(evidence, hotspot)| Some((profile_fix_reason(&hotspot)?, evidence)));
    let Some((reason, evidence)) = worth_fixing else {
        return Err(bad(PROFILE_NOT_WORTH_FIXING_MESSAGE));
    };
    if active_task_id(fixes.pool(), request).await?.is_some() {
        return Err(bad(PROFILE_FIX_ALREADY_RUNNING_MESSAGE));
    }
    let code = fixes.code();
    let locatable = code.locatable_repositories(person, project_id).await?;
    let repository_id = match asked.picked_repository_id {
        Some(picked) => {
            if !locatable.iter().any(|repository| repository.id == picked) {
                return Err(bad(PROFILE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE));
            }
            picked
        }
        None => match locate_repository(code, project_id, &evidence, &locatable).await {
            Some(located) => located.id,
            None if locatable.is_empty() => return Err(bad(NO_LOCATABLE_REPOSITORY_MESSAGE)),
            None => return Err(bad(PROFILE_FIX_PICK_REPOSITORY_MESSAGE)),
        },
    };
    let access = code.access(person, project_id);
    let repository = access.get_readable_repository(repository_id).await?;
    let can_ask = access.can_ask(repository.id).await?;
    if let Some(blocker) = code
        .gate()
        .blocker(person, project_id, Some(&repository), can_ask)
        .await
    {
        return Err(blocker.to_error());
    }
    let context = ContextBuilder {
        db: fixes.db(),
        props: person,
        project_id,
        telemetry: fixes.telemetry().map(|reads| &**reads),
        source_maps: Some(fixes.pool()),
    }
    .build(&[ContextInput::Profile(ProfileInput {
        service_id: request.service_id,
        function_name: request.function_name.to_string(),
        file_name: Some(request.file_name.to_string()),
        profile_type: Some(evidence.kind.selection.clone()),
        window: ProfileWindowInput::Between(request.window.start, request.window.end),
        before: request
            .before_window
            .map(|window| (window.start, window.end)),
    })])
    .await?;
    let message = match asked.message.filter(|message| !message.trim().is_empty()) {
        Some(message) => read_message(Some(&json!(message)))?,
        None => build_request_message(
            &evidence,
            reason,
            service_name(fixes, request).await.as_deref(),
        ),
    };
    let task_id = start_task(
        code,
        project_id,
        StartedTask {
            user_id: Some(asked.user_id),
            repository_id: repository.id,
            message: &message,
            context,
            ai_insight_id: asked.insight_id,
            // Written only while no fix of the function is on its way, decided with the write:
            // two asked at once start one.
            holds_to: &[Problem::of_profile_function(
                request.service_id,
                request.function_name,
                request.file_name,
            )],
            base_branch: None,
            links: TurnLinks::default(),
        },
    )
    .await?;
    if let Some(insight_id) = asked.insight_id {
        link_insight(fixes.pool(), project_id, insight_id, task_id).await?;
    }
    Ok(task_id)
}

/// `describeWindow`: a window as the person reads it in the task, in the one time zone the
/// server can be sure of - "between 08:55 and 09:55 UTC on 2026-10-20", or with both dates when
/// it spans midnight.
pub fn describe_window(start: DateTime<Utc>, end: DateTime<Utc>) -> String {
    let (start_day, end_day) = (
        start.format("%Y-%m-%d").to_string(),
        end.format("%Y-%m-%d").to_string(),
    );
    let (start_clock, end_clock) = (
        start.format("%H:%M").to_string(),
        end.format("%H:%M").to_string(),
    );
    if start_day == end_day {
        format!("between {start_clock} and {end_clock} UTC on {start_day}")
    } else {
        format!("between {start_day} {start_clock} and {end_day} {end_clock} UTC")
    }
}

/// What a profile fix's request is composed of (`composeRequestMessage`'s data).
struct RequestFacts<'a> {
    function_name: &'a str,
    file_name: &'a str,
    category: Option<ProfileCategory>,
    /// What the profile measures, in words: "CPU time".
    kind_noun: String,
    reason: ProfileFixReason,
    service_name: Option<&'a str>,
    own_share: f64,
    window_sample_count: f64,
    window: ProfileWindow,
    /// The share and window it is compared with, when it is.
    before: Option<(f64, ProfileWindow)>,
    is_started_by_oneuptime: bool,
}

/// `composeRequestMessage`: what the AI is asked, in plain words. Its first line is the task's
/// title. A task OneUptime starts on its own says so, and may end with no change.
fn compose_request_message(facts: RequestFacts<'_>) -> String {
    let name = match facts.function_name.is_empty() {
        true => "this function",
        false => facts.function_name,
    };
    let place = match facts.file_name.is_empty() {
        true => String::new(),
        false => format!(" in {}", facts.file_name),
    };
    let goal = match facts.category {
        Some(ProfileCategory::Memory | ProfileCategory::Allocations) => "use less memory",
        Some(ProfileCategory::Locks) => "wait less on locks",
        _ => "faster",
    };
    let of = match facts.service_name {
        Some(service) => format!("{service}'s {}", facts.kind_noun),
        None => facts.kind_noun,
    };
    let finding = match (facts.before, facts.reason) {
        (Some((own_share_before, before)), ProfileFixReason::Grew) => format!(
            "Its share of {of} grew from {} to {} (counting the library and runtime code it calls) {}.",
            format_share(own_share_before),
            format_share(facts.own_share),
            describe_window(before.start, facts.window.end)
        ),
        _ => format!(
            "It takes {} of {of} (counting the library and runtime code it calls), in {} samples {}.",
            format_share(facts.own_share),
            with_commas(facts.window_sample_count),
            describe_window(facts.window.start, facts.window.end)
        ),
    };
    let ask = "The profile attached shows who calls it, what it spends its time calling, and its hottest line. Find why it is costly, change the code so it does less work, keep its behaviour the same, and add or update tests that show it still works.";
    let (finding, ask) = match facts.is_started_by_oneuptime {
        true => (
            format!("OneUptime found this in the service's profiles on its own. {finding}"),
            format!("{ask} If it cannot be made meaningfully faster without changing what it does, or the cost is not in this repository's code, say why and change nothing."),
        ),
        false => (finding, ask.to_string()),
    };
    [
        format!("Make {name}{place} {goal}"),
        String::new(),
        finding,
        String::new(),
        ask,
    ]
    .join("\n")
}

/// `buildRequestMessage`: what the AI is asked, in plain words - and what the person sees, and
/// may edit, before sending. Its first line is the task's title.
pub fn build_request_message(
    evidence: &ProfileFunctionEvidence,
    reason: ProfileFixReason,
    service_name: Option<&str>,
) -> String {
    compose_request_message(RequestFacts {
        function_name: &evidence.function_name,
        file_name: &evidence.file_name,
        category: evidence.kind.category,
        kind_noun: evidence.kind.describe(),
        reason,
        service_name,
        own_share: evidence.own_share,
        window_sample_count: evidence.window_sample_count,
        window: evidence.window,
        before: evidence
            .before
            .as_ref()
            .map(|before| (before.own_share, before.window)),
        is_started_by_oneuptime: false,
    })
}

/// A slow-code finding's profile, as its evidence keeps it (`ProfileInsightEvidence`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileInsightEvidence {
    /// The service whose profiles it was found in.
    pub service_id: Uuid,
    pub function_name: String,
    pub file_name: String,
    pub line_number: f64,
    /// The raw type or kind the profile was read as.
    pub profile_type: String,
    pub category: Option<ProfileCategory>,
    pub reason: ProfileFixReason,
    /// Its share of the window, in percent.
    pub own_share: f64,
    pub window_sample_count: f64,
    pub window: ProfileWindow,
    /// Its share of the window it was compared with, and that window, when it was.
    pub before: Option<(f64, ProfileWindow)>,
}

impl ProfileInsightEvidence {
    /// The finding's `evidence.profile`, when it names its service.
    pub fn of_finding(evidence: &Value) -> Option<Self> {
        let profile = evidence.get("profile")?;
        let text = |key: &str| {
            profile
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let number = |key: &str| profile.get(key).and_then(Value::as_f64);
        let time = |key: &str| {
            profile
                .get(key)
                .and_then(Value::as_str)
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.with_timezone(&Utc))
        };
        let service_id = Uuid::parse_str(profile.get("serviceId")?.as_str()?.trim()).ok()?;
        let window = ProfileWindow {
            start: time("windowStartTime")?,
            end: time("windowEndTime")?,
        };
        let before = match (
            number("ownShareBefore"),
            time("baselineStartTime"),
            time("baselineEndTime"),
        ) {
            (Some(share), Some(start), Some(end)) => Some((share, ProfileWindow { start, end })),
            _ => None,
        };
        Some(Self {
            service_id,
            function_name: text("functionName"),
            file_name: text("fileName"),
            line_number: number("lineNumber").unwrap_or(0.0),
            profile_type: text("profileType"),
            category: ProfileCategory::parse(&text("category")),
            reason: match text("reason").as_str() {
                "Grew" => ProfileFixReason::Grew,
                _ => ProfileFixReason::Hot,
            },
            own_share: number("ownShare").unwrap_or(0.0),
            window_sample_count: number("windowSampleCount").unwrap_or(0.0),
            window,
            before,
        })
    }
}

/// `buildRequestMessageForInsight`: what OneUptime asks of a slow-code finding's task, from
/// the profile the finding keeps.
pub fn build_request_message_for_insight(
    profile: &ProfileInsightEvidence,
    service_name: Option<&str>,
) -> String {
    compose_request_message(RequestFacts {
        function_name: &profile.function_name,
        file_name: &profile.file_name,
        category: profile.category,
        kind_noun: profile.category.map_or_else(
            || format!("the \"{}\" profile", profile.profile_type),
            |category| category.noun().to_string(),
        ),
        reason: profile.reason,
        service_name,
        own_share: profile.own_share,
        window_sample_count: profile.window_sample_count,
        window: profile.window,
        before: profile.before,
        is_started_by_oneuptime: true,
    })
}

/// `pickRepository`: the repository the function's file is in, of the connected ones the rules
/// allow - or the only such repository, when its file is not found in any (a profile can name a
/// file by a path the repository does not use). None when there is no telling.
async fn pick_repository(
    code: &CodeTaskApiState,
    project_id: Uuid,
    profile: &ProfileInsightEvidence,
    repositories: &[Repository],
) -> Option<Repository> {
    if !profile.file_name.is_empty() && normalize_path(&profile.file_name).is_some() {
        let read = code
            .read_trees(project_id, repositories.to_vec(), None)
            .await;
        let frame = Frame {
            file_name: profile.file_name.clone(),
            line_number: profile.line_number.max(0.0).floor() as i64,
        };
        let links = match_frames(&[frame], &read, false);
        let found = links
            .first()
            .and_then(|link| link.get("repositoryId"))
            .and_then(Value::as_str);
        if let Some(located) = found.and_then(|found| {
            repositories
                .iter()
                .find(|repository| repository.id.to_string() == found)
        }) {
            return Some(located.clone());
        }
    }
    match repositories {
        [only] => Some(only.clone()),
        _ => None,
    }
}

/// `ProfileInsightFix.startOrSkip`: the task OneUptime starts on its own for a slow-code
/// finding, as the Profiles product's AI rules decided (`work`) - the request the Profiler's
/// Fix with AI makes, with the finding's profile as its context, in the repository that holds
/// the function's file of those the rules allow, written as OneUptime's own with the rules' LLM
/// provider. A person's fix of the same function on its way is the finding's fix. Skipped, to be
/// looked at again on the next scan, while the day's share is used up, no allowed repository is
/// connected or holds the file, Code's gate says no, or the repository is at its cap.
pub(crate) async fn start_on_its_own(
    code: &CodeTaskApiState,
    finding: &LaneFinding,
    project_id: Uuid,
    work: &TelemetryWork,
) -> Result<AutomaticFix, DbError> {
    let Some(profile) = ProfileInsightEvidence::of_finding(&finding.evidence) else {
        return Ok(AutomaticFix::Skipped(FixSkip::NoEvidence));
    };
    if let Some(skip) = daily_share_skip(code, project_id).await? {
        return Ok(AutomaticFix::Skipped(skip));
    }
    let function = Problem::of_profile_function(
        profile.service_id,
        &profile.function_name,
        &profile.file_name,
    );
    let mut connection = code.pool().acquire().await.map_err(failed)?;
    let on_its_way = find_turn_on_its_way(&mut connection, project_id, &function)
        .await
        .map_err(failed)?;
    drop(connection);
    if let Some(turn) = on_its_way {
        return Ok(AutomaticFix::Started(turn.task_id()));
    }
    let root = InteractionProps::root();
    let allowed: Vec<Repository> = code
        .locatable_repositories(&root, project_id)
        .await?
        .into_iter()
        .filter(|repository| {
            work.repositories.is_every_repository
                || work
                    .repositories
                    .repository_ids
                    .contains(&repository.id.to_string().to_lowercase())
        })
        .collect();
    if allowed.is_empty() {
        return Ok(AutomaticFix::Skipped(FixSkip::NoRepository));
    }
    let Some(picked) = pick_repository(code, project_id, &profile, &allowed).await else {
        return Ok(AutomaticFix::Skipped(FixSkip::RepositoryNotFound));
    };
    let repository = match repository_to_fix_in(code, project_id, picked.id).await? {
        Ok(repository) => repository,
        Err(skip) => return Ok(AutomaticFix::Skipped(skip)),
    };
    let context = ContextBuilder {
        db: code.db(),
        props: &root,
        project_id,
        telemetry: code.telemetry().map(|reads| &**reads),
        source_maps: Some(code.pool()),
    }
    .build(&[ContextInput::Profile(ProfileInput {
        service_id: profile.service_id,
        function_name: profile.function_name.clone(),
        file_name: Some(profile.file_name.clone()),
        profile_type: Some(profile.profile_type.clone()),
        window: ProfileWindowInput::Between(profile.window.start, profile.window.end),
        before: profile.before.map(|(_, before)| (before.start, before.end)),
    })])
    .await?;
    let message = build_request_message_for_insight(
        &profile,
        finding
            .service_name
            .as_deref()
            .filter(|service| !service.is_empty()),
    );
    let task_id = start_task(
        code,
        project_id,
        StartedTask {
            user_id: None,
            repository_id: repository.id,
            message: &message,
            context,
            ai_insight_id: Some(finding.id),
            // Never beside a person's fix of the function started the same moment.
            holds_to: &[function],
            base_branch: None,
            links: TurnLinks {
                llm_provider_id: work.llm_provider_id,
                ..TurnLinks::default()
            },
        },
    )
    .await?;
    Ok(AutomaticFix::Started(task_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hot(own_share: f64) -> ProfileHotspotEvidence {
        ProfileHotspotEvidence {
            category: Some(ProfileCategory::Cpu),
            is_own_code: true,
            own_share,
            own_share_before: None,
            function_sample_count: 40.0,
            window_sample_count: 400.0,
        }
    }

    #[test]
    fn a_function_is_worth_a_fix_when_its_own_code_takes_or_gained_real_time() {
        assert_eq!(profile_fix_reason(&hot(5.0)), Some(ProfileFixReason::Hot));
        assert_eq!(profile_fix_reason(&hot(4.9)), None);
        // Growth is named first, and counts while the share is still small.
        let grew = ProfileHotspotEvidence {
            own_share_before: Some(1.0),
            ..hot(4.0)
        };
        assert_eq!(profile_fix_reason(&grew), Some(ProfileFixReason::Grew));
        let grew_little = ProfileHotspotEvidence {
            own_share_before: Some(2.0),
            ..hot(4.0)
        };
        assert_eq!(profile_fix_reason(&grew_little), None);
        // A library's code, a goroutine count, a raw type of no kind, too few samples.
        for refused in [
            ProfileHotspotEvidence {
                is_own_code: false,
                ..hot(50.0)
            },
            ProfileHotspotEvidence {
                category: Some(ProfileCategory::Goroutines),
                ..hot(50.0)
            },
            ProfileHotspotEvidence {
                category: None,
                ..hot(50.0)
            },
            ProfileHotspotEvidence {
                function_sample_count: 19.0,
                ..hot(50.0)
            },
            ProfileHotspotEvidence {
                window_sample_count: 99.0,
                ..hot(50.0)
            },
            ProfileHotspotEvidence {
                own_share: f64::NAN,
                ..hot(50.0)
            },
        ] {
            assert_eq!(profile_fix_reason(&refused), None, "{refused:?}");
        }
    }

    fn offer(input: ProfileFixOfferInput<'_>) -> (Offer, Option<String>) {
        let decided = profile_fix_offer(input);
        (decided.offer, decided.blocker.map(|blocker| blocker.kind))
    }

    #[test]
    fn the_offer_says_the_one_step_in_the_way() {
        let evidence = hot(20.0);
        let input = |blocker: Option<&str>| ProfileFixOfferInput {
            evidence: &evidence,
            is_ai_enabled: true,
            has_active_fix: false,
            has_connected_repository: true,
            blocker: blocker.map(|kind| ProfileFixBlocker {
                kind: kind.to_string(),
                message: "m".to_string(),
            }),
        };
        assert_eq!(offer(input(None)), (Offer::Act, None));
        assert_eq!(
            offer(input(Some("PlanRequired"))),
            (Offer::SetUp, Some("PlanRequired".to_string()))
        );
        // One who may not ask in the repository is offered nothing.
        assert_eq!(offer(input(Some("NoPermission"))), (Offer::None, None));
        assert_eq!(
            offer(ProfileFixOfferInput {
                has_connected_repository: false,
                ..input(None)
            }),
            (Offer::SetUp, Some("RepositoryNotConnected".to_string()))
        );
        assert_eq!(
            offer(ProfileFixOfferInput {
                has_active_fix: true,
                ..input(None)
            }),
            (Offer::InProgress, None)
        );
        assert_eq!(
            offer(ProfileFixOfferInput {
                is_ai_enabled: false,
                ..input(None)
            }),
            (Offer::None, None)
        );
        let cold = hot(1.0);
        assert_eq!(
            offer(ProfileFixOfferInput {
                evidence: &cold,
                ..input(None)
            }),
            (Offer::None, None)
        );
    }

    #[test]
    fn the_answer_is_written_as_the_panel_reads_it() {
        let suggestion = ProfileFixSuggestion {
            offer: ProfileFixOffer {
                offer: Offer::InProgress,
                reason: Some(ProfileFixReason::Grew),
                blocker: None,
            },
            evidence: Some(ProfileHotspotEvidence {
                own_share_before: Some(2.5),
                ..hot(17.5)
            }),
            task_id: Some(Uuid::from_u128(7)),
            is_hidden: true,
            ..ProfileFixSuggestion::none()
        };
        assert_eq!(
            suggestion.to_json(),
            json!({
                "offer": "InProgress", "reason": "Grew", "blocker": null,
                "evidence": {
                    "category": "cpu", "isOwnCode": true, "ownShare": 17.5, "ownShareBefore": 2.5,
                    "functionSampleCount": 40, "windowSampleCount": 400,
                },
                "repository": null, "repositories": [], "taskId": null, "isHidden": true,
            })
        );
        assert_eq!(
            ProfileFixSuggestion::none().to_json(),
            json!({
                "offer": "None", "reason": null, "blocker": null, "evidence": null,
                "repository": null, "repositories": [], "taskId": null,
            })
        );
    }

    #[test]
    fn a_window_reads_in_one_time_zone_with_both_dates_across_midnight() {
        let at = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .map(|time| time.with_timezone(&Utc))
                .unwrap_or_default()
        };
        assert_eq!(
            describe_window(at("2026-10-20T08:55:12Z"), at("2026-10-20T09:55:00Z")),
            "between 08:55 and 09:55 UTC on 2026-10-20"
        );
        assert_eq!(
            describe_window(at("2026-10-20T23:30:00Z"), at("2026-10-21T00:30:00Z")),
            "between 2026-10-20 23:30 and 2026-10-21 00:30 UTC"
        );
    }

    #[test]
    fn a_slow_code_findings_task_asks_what_the_profiler_asks_and_says_oneuptime_found_it() {
        let evidence = json!({ "profile": {
            "serviceId": "7F1F0000-0000-4000-8000-0000000000D1", "functionName": "parse",
            "fileName": "src/orders/parser.ts", "lineNumber": 12, "profileType": "cpu",
            "category": "cpu", "reason": "Grew", "ownShare": 40, "ownShareBefore": 10,
            "windowSampleCount": 1600,
            "windowStartTime": "2026-12-18T08:00:00.000Z", "windowEndTime": "2026-12-18T09:00:00.000Z",
            "baselineStartTime": "2026-12-18T06:00:00.000Z", "baselineEndTime": "2026-12-18T07:00:00.000Z",
        } });
        let profile = ProfileInsightEvidence::of_finding(&evidence);
        let Some(profile) = profile else {
            return assert_eq!(evidence, Value::Null, "the profile was not read");
        };
        assert_eq!(
            profile.service_id.to_string(),
            "7f1f0000-0000-4000-8000-0000000000d1"
        );
        assert_eq!(
            build_request_message_for_insight(&profile, Some("checkout")),
            [
                "Make parse in src/orders/parser.ts faster",
                "",
                "OneUptime found this in the service's profiles on its own. Its share of checkout's CPU time grew from 10% to 40% (counting the library and runtime code it calls) between 06:00 and 09:00 UTC on 2026-12-18.",
                "",
                "The profile attached shows who calls it, what it spends its time calling, and its hottest line. Find why it is costly, change the code so it does less work, keep its behaviour the same, and add or update tests that show it still works. If it cannot be made meaningfully faster without changing what it does, or the cost is not in this repository's code, say why and change nothing.",
            ]
            .join("\n")
        );
        // A raw type of no kind is named; memory is made to use less.
        let raw = ProfileInsightEvidence {
            category: None,
            profile_type: "inuse_space".to_string(),
            reason: ProfileFixReason::Hot,
            before: None,
            ..profile.clone()
        };
        assert!(build_request_message_for_insight(&raw, None).contains(
            "It takes 40% of the \"inuse_space\" profile (counting the library and runtime code it calls), in 1,600 samples"
        ));
        let memory = ProfileInsightEvidence {
            category: Some(ProfileCategory::Memory),
            ..profile
        };
        assert!(build_request_message_for_insight(&memory, None)
            .starts_with("Make parse in src/orders/parser.ts use less memory\n"));
        // A finding that names no service has no profile to fix by.
        assert_eq!(
            ProfileInsightEvidence::of_finding(&json!({ "profile": { "functionName": "parse" } })),
            None
        );
    }
}

#[cfg(test)]
#[path = "profile_fix_tests.rs"]
mod coverage_tests;

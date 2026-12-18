//! What every telemetry lane's "Fix with AI" shares (Node's `TelemetryAiFix` and
//! `Utils/Suggestions/TelemetryAiFixSuggestion`): the pull request OneUptime AI would open on
//! its own for a finding of Traces, Exceptions, Logs or Metrics, asked for by a person - what an
//! AI rule that asks before fixing leaves to them, and what anyone may ask for on any open
//! finding that has no fix yet.
//!
//! The server decides the offer (`POST /telemetry-ai/fix-suggestion`) by the same gates its
//! create route checks (`POST /telemetry-ai/fix`), so the page never offers a fix that is then
//! refused:
//!
//! - `None`: nothing at all - AI is off, the finding is closed or has its fix, or nothing the
//!   person could do here would start one;
//! - `Act`: Fix with AI - with a picker first when no repository was found to hold the code for
//!   certain;
//! - `SetUp`: the one step in the way - connect a repository in Code, or what Code's gate says
//!   (credits, a Runner, the plan);
//! - `InProgress`: the Code task already working on it - or, when the person may not read that
//!   task, only that a fix is there.
//!
//! One task per problem: a Code task about the finding already on its way (one OneUptime
//! started, or one a person asked for from the finding) is the finding's fix, not a reason for a
//! second ([`Problem::of_insight`]).

use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::on_its_way::{find_turn_on_its_way, Problem};
use super::suggestion::{code_fix_offer, Offer, OfferInput};
use crate::code_task::access::{select_of, table, text_at, uuid_at, Repository};
use crate::code_task::gate::Blocker;
use crate::code_task::reads::Runs;
use crate::code_task::CodeTaskApiState;

/// `TELEMETRY_AI_FIX_CONNECT_REPOSITORY_MESSAGE`: the set-up step when no repository is
/// connected.
pub const TELEMETRY_AI_FIX_CONNECT_REPOSITORY_MESSAGE: &str = "Connect the repository that holds this code in Code, so OneUptime AI can open a pull request in it.";

/// The finding statuses that close it (`AIInsightStatusHelper.isTerminalStatus`).
const CLOSED_STATUSES: [&str; 2] = ["Resolved", "Dismissed"];

/// What stands between the person and the fix, as a set-up step (`TelemetryAiFixBlocker`, a
/// `SuggestionBlocker`): Code's gate, in its own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryAiFixBlocker {
    /// `CodeTaskBlockerType`.
    pub kind: String,
    /// What to do about it.
    pub message: String,
    /// The Runner of the project's own the repository works on, when it is known.
    pub runner_name: Option<String>,
    /// The repository Code's gate was asked about, when it was asked about one.
    pub repository_id: Option<Uuid>,
}

impl TelemetryAiFixBlocker {
    /// Code's gate's answer for `repository_id` (`toSuggestionBlocker`).
    pub(crate) fn of(blocker: &Blocker, repository_id: Option<Uuid>) -> Self {
        Self {
            kind: blocker.kind.to_string(),
            message: blocker.message.clone(),
            runner_name: blocker.runner_name.clone(),
            repository_id,
        }
    }

    /// `suggestionBlockerToJSON`.
    pub fn to_json(&self) -> Value {
        let mut json = Map::from_iter([
            ("type".to_string(), json!(self.kind)),
            ("message".to_string(), json!(self.message)),
        ]);
        if let Some(runner_name) = self.runner_name.as_deref().filter(|name| !name.is_empty()) {
            json.insert("runnerName".to_string(), json!(runner_name));
        }
        if let Some(repository_id) = self.repository_id {
            json.insert("repositoryId".to_string(), json!(repository_id.to_string()));
        }
        Value::Object(json)
    }
}

/// A repository the fix can be asked in (`TelemetryAiFixRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryAiFixRepository {
    /// Its id.
    pub id: Uuid,
    /// Its name, as the picker shows it.
    pub name: String,
}

impl TelemetryAiFixRepository {
    /// `TraceInsightFix.toRepository`: a locatable repository's id and name.
    pub(crate) fn of(repository: &Repository) -> Self {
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

/// What `POST /telemetry-ai/fix-suggestion` answers (`TelemetryAiFixSuggestion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryAiFixSuggestion {
    /// What the page offers.
    pub offer: Offer,
    /// SetUp: the step in the way.
    pub blocker: Option<TelemetryAiFixBlocker>,
    /// The repository the code was found in, when one holds it for certain.
    pub repository: Option<TelemetryAiFixRepository>,
    /// When none does: the ones the person can ask in, to pick from.
    pub repositories: Vec<TelemetryAiFixRepository>,
    /// InProgress: the Code task already working on it.
    pub task_id: Option<Uuid>,
    /// InProgress, in a task the person may not read: a fix is there, and nothing of it shows.
    pub is_hidden: bool,
    /// Act: the Code recipe the pull request would be, when the lane says (an exception's is a
    /// fix, or better handling of an expected error); none for a request in Code.
    pub recipe: Option<&'static str>,
}

impl TelemetryAiFixSuggestion {
    /// `NO_TELEMETRY_AI_FIX_SUGGESTION`.
    pub fn none() -> Self {
        Self {
            offer: Offer::None,
            blocker: None,
            repository: None,
            repositories: Vec::new(),
            task_id: None,
            is_hidden: false,
            recipe: None,
        }
    }

    /// `HIDDEN_TELEMETRY_AI_FIX_SUGGESTION`: a fix on its way in a task hidden from the person -
    /// there, and nothing of it.
    pub fn hidden() -> Self {
        Self {
            offer: Offer::InProgress,
            is_hidden: true,
            ..Self::none()
        }
    }

    /// The offer and its step alone, as a set-up step or nothing is answered
    /// (`{ ...NO_TELEMETRY_AI_FIX_SUGGESTION, ...offer }`).
    pub fn of_offer(offer: TelemetryAiFixOffer) -> Self {
        Self {
            offer: offer.offer,
            blocker: offer.blocker,
            ..Self::none()
        }
    }

    /// `telemetryAiFixSuggestionToJSON`.
    pub fn to_json(&self) -> Value {
        let mut answer = Map::from_iter([
            ("offer".to_string(), json!(self.offer.as_str())),
            (
                "blocker".to_string(),
                self.blocker
                    .as_ref()
                    .map_or(Value::Null, TelemetryAiFixBlocker::to_json),
            ),
            (
                "repository".to_string(),
                self.repository
                    .as_ref()
                    .map_or(Value::Null, TelemetryAiFixRepository::to_json),
            ),
            (
                "repositories".to_string(),
                Value::Array(
                    self.repositories
                        .iter()
                        .map(TelemetryAiFixRepository::to_json)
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
        if let Some(recipe) = self.recipe {
            answer.insert("recipe".to_string(), json!(recipe));
        }
        Value::Object(answer)
    }
}

/// What the offer is decided from (`TelemetryAiFixOfferInput`).
#[derive(Debug, Clone, Default)]
pub struct TelemetryAiFixOfferInput {
    /// The project has AI on.
    pub is_ai_enabled: bool,
    /// An open finding of a lane's, with no fix linked, and evidence to fix by.
    pub is_fixable: bool,
    /// A Code task about it is already queued or running.
    pub has_active_fix: bool,
    /// A repository the person could ask in is connected.
    pub has_connected_repository: bool,
    /// What Code's gate says for the repository the fix would be asked in.
    pub blocker: Option<TelemetryAiFixBlocker>,
}

/// The offer and the step in the way (`TelemetryAiFixOffer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryAiFixOffer {
    /// What the page offers.
    pub offer: Offer,
    /// SetUp: the step.
    pub blocker: Option<TelemetryAiFixBlocker>,
}

/// `getTelemetryAiFixOffer`: the shared code-fix decision (AI off or nothing to fix -> nothing;
/// a fix on its way -> a link to it; no repository -> a quiet link to connect one, the finding
/// being on screen), and a Code blocker as a set-up step in Code's own words - but none for a
/// person who may not ask in the repository, whom nothing here would let start the fix.
pub fn telemetry_ai_fix_offer(input: TelemetryAiFixOfferInput) -> TelemetryAiFixOffer {
    let offer = code_fix_offer(OfferInput {
        is_ai_enabled: input.is_ai_enabled,
        applies: input.is_fixable,
        has_active_fix: input.has_active_fix,
        has_connected_repository: input.has_connected_repository,
        // The finding is on screen: worth a quiet "connect a repository" link.
        is_backed_by_evidence: true,
        ..OfferInput::default()
    });
    match (offer, input.blocker) {
        (Offer::SetUp, _) => TelemetryAiFixOffer {
            offer,
            blocker: Some(TelemetryAiFixBlocker {
                kind: "RepositoryNotConnected".to_string(),
                message: TELEMETRY_AI_FIX_CONNECT_REPOSITORY_MESSAGE.to_string(),
                runner_name: None,
                repository_id: None,
            }),
        },
        (Offer::Act, Some(blocker)) if blocker.kind == "NoPermission" => TelemetryAiFixOffer {
            offer: Offer::None,
            blocker: None,
        },
        (Offer::Act, Some(blocker)) => TelemetryAiFixOffer {
            offer: Offer::SetUp,
            blocker: Some(blocker),
        },
        (offer, _) => TelemetryAiFixOffer {
            offer,
            blocker: None,
        },
    }
}

/// What a person's click on "Fix with AI" asks (the lanes' `createFixTask` data).
#[derive(Debug, Clone, Copy)]
pub struct TelemetryAiFixAsked<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The finding.
    pub insight_id: Uuid,
    /// Who clicked.
    pub user_id: Uuid,
    /// Their permissions, pinned to the project.
    pub person: &'a InteractionProps,
    /// The repository they picked, when none was found for certain.
    pub repository_id: Option<Uuid>,
}

/// A lane's finding, as its fix reads it (the lanes' `INSIGHT_SELECT`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LaneFinding {
    pub(crate) id: Uuid,
    pub(crate) insight_type: String,
    pub(crate) status: Option<String>,
    pub(crate) service_name: Option<String>,
    pub(crate) telemetry_service_id: Option<Uuid>,
    pub(crate) telemetry_exception_id: Option<Uuid>,
    pub(crate) evidence: Value,
    pub(crate) fix_ai_run_id: Option<Uuid>,
    pub(crate) classification: Option<String>,
}

impl LaneFinding {
    /// Closed: resolved or dismissed, or of no status at all (`!status || isTerminalStatus`).
    pub(crate) fn is_closed(&self) -> bool {
        self.status
            .as_deref()
            .is_none_or(|status| CLOSED_STATUSES.contains(&status))
    }

    /// Its service's name, "" for none (`insight.serviceName || ""`).
    pub(crate) fn service_name(&self) -> &str {
        self.service_name.as_deref().unwrap_or_default()
    }
}

/// `readInsight`: the finding `insight_id` of the project, of one of `insight_types`, as
/// `person` may read it; none when there is none they may read.
pub(crate) async fn read_lane_finding(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
    insight_types: &[&str],
) -> Result<Option<LaneFinding>, DbError> {
    let query = Map::from_iter([
        ("_id".to_string(), json!(insight_id.to_string())),
        ("projectId".to_string(), json!(project_id.to_string())),
        (
            "insightType".to_string(),
            json!({ "_type": "Includes", "value": insight_types }),
        ),
    ]);
    let found = code
        .db()
        .find_by(
            table("AIInsight")?,
            query,
            Some(&select_of(&[
                "_id",
                "projectId",
                "insightType",
                "status",
                "serviceName",
                "telemetryServiceId",
                "telemetryExceptionId",
                "evidence",
                "fixAiRunId",
                "classification",
            ])),
            None,
            0,
            1,
            person,
            false,
        )
        .await?;
    Ok(found.rows.first().and_then(|row| {
        Some(LaneFinding {
            id: uuid_at(row, "_id")?,
            insight_type: text_at(row, "insightType")?,
            status: text_at(row, "status"),
            service_name: text_at(row, "serviceName"),
            telemetry_service_id: uuid_at(row, "telemetryServiceId"),
            telemetry_exception_id: uuid_at(row, "telemetryExceptionId"),
            evidence: row.get("evidence").cloned().unwrap_or(Value::Null),
            fix_ai_run_id: uuid_at(row, "fixAiRunId"),
            classification: text_at(row, "classification"),
        })
    }))
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("a finding's fix could not be decided: {error}"))
}

/// `TelemetryAiFix.findActiveTaskIdForInsight`: the Code task about the finding that is still on
/// its way - one OneUptime started, or one a person asked for from it - by the rule every fix
/// holds to: a turn of it queued or running, its first turn, the fix asked again or a reply
/// someone sent in Code.
pub(crate) async fn active_task_id_for_insight(
    pool: &PgPool,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<Option<Uuid>, DbError> {
    active_task_id(pool, project_id, &Problem::of_insight(insight_id)).await
}

/// The task of the fix of `problem` on its way, if one is.
pub(crate) async fn active_task_id(
    pool: &PgPool,
    project_id: Uuid,
    problem: &Problem,
) -> Result<Option<Uuid>, DbError> {
    let mut connection = pool.acquire().await.map_err(failed)?;
    let turn = find_turn_on_its_way(&mut connection, project_id, problem)
        .await
        .map_err(failed)?;
    Ok(turn.map(|turn| turn.task_id()))
}

/// `TelemetryAiFix.getInProgressSuggestion`: what the finding says of the Code task already on
/// its way, read as the task's own page reads it for `reader` - one they may not read is there,
/// so no second fix is offered, and nothing of it shows, not even the link to it.
pub(crate) async fn in_progress_suggestion(
    pool: &PgPool,
    project_id: Uuid,
    task_id: Uuid,
    reader: &InteractionProps,
) -> Result<TelemetryAiFixSuggestion, DbError> {
    let readable = Runs { pool, project_id }
        .readable_ids(&[task_id], reader)
        .await?;
    if !readable.contains(&task_id) {
        return Ok(TelemetryAiFixSuggestion::hidden());
    }
    Ok(TelemetryAiFixSuggestion {
        offer: Offer::InProgress,
        task_id: Some(task_id),
        ..TelemetryAiFixSuggestion::none()
    })
}

/// `TraceInsightFix.getAskableRepositories`: the repositories whose code OneUptime reads, of the
/// ones the person may read, that they may ask AI to work in - every one of them, however many,
/// asked of all at once. What every lane's Fix with AI picks from.
pub(crate) async fn askable_repositories(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
) -> Result<Vec<Repository>, DbError> {
    let readable = code.locatable_repositories(person, project_id).await?;
    let ids: Vec<Uuid> = readable.iter().map(|repository| repository.id).collect();
    let askable = code
        .access(person, project_id)
        .askable_repository_ids(&ids)
        .await?;
    Ok(readable
        .into_iter()
        .filter(|repository| askable.contains(&repository.id))
        .collect())
}

/// The finding links its fix, once: a fix linked meanwhile (OneUptime opened one on its own, or
/// someone else asked) keeps its link, and a closed finding stays closed.
pub(crate) async fn link_insight(
    pool: &PgPool,
    project_id: Uuid,
    insight_id: Uuid,
    task_id: Uuid,
) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "AIInsight" SET "status" = 'FixOpened', "fixAiRunId" = $3,
                  "version" = "version" + 1, "updatedAt" = now()
            WHERE "_id" = $1 AND "projectId" = $2 AND "fixAiRunId" IS NULL
              AND "status" IN ('Detected', 'ActionRequired') AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(task_id)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocker(kind: &str) -> TelemetryAiFixBlocker {
        TelemetryAiFixBlocker {
            kind: kind.to_string(),
            message: "m".to_string(),
            runner_name: None,
            repository_id: None,
        }
    }

    fn decide(input: TelemetryAiFixOfferInput) -> (Offer, Option<String>) {
        let decided = telemetry_ai_fix_offer(input);
        (decided.offer, decided.blocker.map(|blocker| blocker.kind))
    }

    #[test]
    fn the_offer_says_the_one_step_in_the_way() {
        let ready = || TelemetryAiFixOfferInput {
            is_ai_enabled: true,
            is_fixable: true,
            has_active_fix: false,
            has_connected_repository: true,
            blocker: None,
        };
        assert_eq!(decide(ready()), (Offer::Act, None));
        assert_eq!(
            decide(TelemetryAiFixOfferInput {
                blocker: Some(blocker("NoAgent")),
                ..ready()
            }),
            (Offer::SetUp, Some("NoAgent".to_string()))
        );
        // One who may not ask in the repository is offered nothing.
        assert_eq!(
            decide(TelemetryAiFixOfferInput {
                blocker: Some(blocker("NoPermission")),
                ..ready()
            }),
            (Offer::None, None)
        );
        let unconnected = telemetry_ai_fix_offer(TelemetryAiFixOfferInput {
            has_connected_repository: false,
            ..ready()
        });
        assert_eq!(unconnected.offer, Offer::SetUp);
        assert_eq!(
            unconnected
                .blocker
                .map(|blocker| (blocker.kind, blocker.message)),
            Some((
                "RepositoryNotConnected".to_string(),
                TELEMETRY_AI_FIX_CONNECT_REPOSITORY_MESSAGE.to_string()
            ))
        );
        assert_eq!(
            decide(TelemetryAiFixOfferInput {
                has_active_fix: true,
                ..ready()
            }),
            (Offer::InProgress, None)
        );
        for off in [
            TelemetryAiFixOfferInput {
                is_ai_enabled: false,
                ..ready()
            },
            TelemetryAiFixOfferInput {
                is_fixable: false,
                ..ready()
            },
        ] {
            assert_eq!(decide(off), (Offer::None, None));
        }
    }

    #[test]
    fn the_suggestion_is_written_as_the_page_reads_it() {
        assert_eq!(
            TelemetryAiFixSuggestion::none().to_json(),
            json!({ "offer": "None", "blocker": null, "repository": null, "repositories": [], "taskId": null })
        );
        // A task hidden from the person links to nothing.
        let hidden = TelemetryAiFixSuggestion {
            task_id: Some(Uuid::nil()),
            ..TelemetryAiFixSuggestion::hidden()
        };
        assert_eq!(
            hidden.to_json(),
            json!({ "offer": "InProgress", "blocker": null, "repository": null, "repositories": [], "taskId": null, "isHidden": true })
        );
        let repository_id = Uuid::from_u128(7);
        let set_up = TelemetryAiFixSuggestion::of_offer(TelemetryAiFixOffer {
            offer: Offer::SetUp,
            blocker: Some(TelemetryAiFixBlocker {
                runner_name: Some("eu-runner".to_string()),
                repository_id: Some(repository_id),
                ..blocker("RunnerOffline")
            }),
        });
        assert_eq!(
            set_up.to_json()["blocker"],
            json!({ "type": "RunnerOffline", "message": "m", "runnerName": "eu-runner", "repositoryId": repository_id.to_string() })
        );
        let act = TelemetryAiFixSuggestion {
            offer: Offer::Act,
            repositories: vec![TelemetryAiFixRepository {
                id: repository_id,
                name: "shop".to_string(),
            }],
            recipe: Some("ImproveExceptionHandling"),
            ..TelemetryAiFixSuggestion::none()
        };
        assert_eq!(
            act.to_json(),
            json!({
                "offer": "Act", "blocker": null, "repository": null,
                "repositories": [{ "id": repository_id.to_string(), "name": "shop" }],
                "taskId": null, "recipe": "ImproveExceptionHandling"
            })
        );
    }

    #[test]
    fn a_finding_with_no_status_or_a_terminal_one_is_closed() {
        let finding = |status: Option<&str>| LaneFinding {
            id: Uuid::nil(),
            insight_type: "TraceSlowOperation".to_string(),
            status: status.map(str::to_string),
            service_name: None,
            telemetry_service_id: None,
            telemetry_exception_id: None,
            evidence: Value::Null,
            fix_ai_run_id: None,
            classification: None,
        };
        assert!(!finding(Some("Detected")).is_closed());
        assert!(!finding(Some("ActionRequired")).is_closed());
        assert!(!finding(Some("FixOpened")).is_closed());
        assert!(finding(Some("Resolved")).is_closed());
        assert!(finding(Some("Dismissed")).is_closed());
        assert!(finding(None).is_closed());
        assert_eq!(finding(None).service_name(), "");
    }
}

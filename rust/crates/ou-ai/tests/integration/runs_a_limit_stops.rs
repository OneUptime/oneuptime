//! A run of OneUptime AI that reaches a limit, or reads more than its model takes in at once,
//! ends with an answer: what it found, and the note that names the limit. The cases of Node's
//! `ObservabilityAssistantLimits`, `ChatAgentRunnerRunLimits` and `...LeftOutResults` tests on
//! the loop every such run has, then investigations and a triage from the queue to what people
//! read of them. A step of a workflow keeps to its time.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_ai::project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
use ou_ai::run_limits::{run_limits_settings_url, AiRunLimitsSource};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::*;
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) type Failure = Box<dyn std::error::Error>;
type TestResult = Result<(), Failure>;

const DASHBOARD: &str = "https://oneuptime.example.com/dashboard";
/// The time a run is given here.
const TIME: Duration = Duration::from_millis(900);
/// Longer than what is left of it once it has begun: what takes this long ends past it.
const LONGER: Duration = Duration::from_millis(1_000);
/// The time a step of a workflow is given: a call of the model needs a second of it, which is
/// there for the first call, and not once something took `LONGER`.
const STEP_TIME_MS: u64 = 1_900;
const FOUND: &str = "**Summary** — checkout fails since its pool is exhausted [C1].";

/// What the model says when it is asked.
#[derive(Debug, Clone)]
pub(crate) enum Reply {
    /// Calls these tools, with these arguments.
    Tools(Vec<(&'static str, Value)>),
    /// Answers.
    Says(&'static str),
    /// Answers, cut off at the output length limit.
    SaysFirst(&'static str),
}

pub(crate) fn tool(name: &'static str, arguments: Value) -> Reply {
    Reply::Tools(vec![(name, arguments)])
}

/// A model that gives the replies it is scripted, each after a while. As a real provider's
/// call, one that is given less time than it takes is cut off; and offered no tools, it answers.
#[derive(Debug, Default)]
pub(crate) struct Scripted {
    replies: Mutex<VecDeque<(Duration, Reply)>>,
    asked: Mutex<Vec<AiLogRequest>>,
    /// The tokens a call costs.
    tokens: i64,
    /// Told when a call is made, before it is answered.
    on_call: Option<Arc<dyn OnCall>>,
}

/// What happens when the model is asked for the `nth` time (from 1).
#[async_trait]
trait OnCall: std::fmt::Debug + Send + Sync {
    async fn asked(&self, nth: usize) -> Result<(), sqlx::Error>;
}

impl Scripted {
    pub(crate) fn new(replies: Vec<(Duration, Reply)>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            tokens: 100,
            ..Self::default()
        }
    }

    pub(crate) fn asked(&self) -> Vec<AiLogRequest> {
        self.asked.lock().clone()
    }
}

/// How long a conversation is, as it is held to its size: every text and call in it.
fn length_of(request: &AiLogRequest) -> usize {
    let calls = |message: &LLMMessage| -> usize {
        message
            .tool_calls
            .iter()
            .flatten()
            .map(|call| {
                let arguments = Value::Object(call.arguments.clone()).to_string();
                arguments.encode_utf16().count() + call.name.len()
            })
            .sum()
    };
    request
        .messages
        .iter()
        .map(|message| message.content.encode_utf16().count() + calls(message))
        .sum()
}

#[async_trait]
impl ProjectLlm for Scripted {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let (takes, reply) = match request.feature.as_str() {
            // What reads the finished report.
            AI_INVESTIGATION_TLDR_FEATURE => {
                (Duration::ZERO, Reply::Says("The pool is exhausted."))
            }
            AI_CONFIDENCE_CLASSIFICATION_FEATURE => (Duration::ZERO, Reply::Says("NO_CODE_FIX")),
            _ => {
                let nth = {
                    let mut asked = self.asked.lock();
                    asked.push(request.clone());
                    asked.len()
                };
                if let Some(on_call) = &self.on_call {
                    on_call
                        .asked(nth)
                        .await
                        .map_err(|error| DbError::Database(error.to_string()))?;
                }
                let mut replies = self.replies.lock();
                while request.tools.is_none()
                    && matches!(replies.front(), Some((_, Reply::Tools(_))))
                {
                    replies.pop_front();
                }
                replies
                    .pop_front()
                    .unwrap_or((Duration::ZERO, Reply::Says("Nothing more to add.")))
            }
        };
        let given = request.request_timeout_in_ms.map(Duration::from_millis);
        if let Some(given) = given.filter(|given| *given < takes) {
            tokio::time::sleep(given).await;
            return Err(DbError::BadData(
                "The LLM provider did not respond within 1 seconds.".to_string(),
            ));
        }
        tokio::time::sleep(takes).await;
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = self.tokens;
        log.model_name = Some("project-model".to_string());
        let (content, tool_calls, stop_reason) = match reply {
            Reply::Says(text) => (text, None, StopReason::Stop),
            Reply::SaysFirst(text) => (text, None, StopReason::Length),
            Reply::Tools(calls) => {
                let calls = calls
                    .into_iter()
                    .enumerate()
                    .map(|(at, (name, arguments))| {
                        // As some providers do, each answer numbers its calls from the start.
                        LLMToolCall {
                            id: format!("call-{at}"),
                            name: name.to_string(),
                            arguments: arguments.as_object().cloned().unwrap_or_default(),
                            arguments_parse_error: None,
                        }
                    });
                ("", Some(calls.collect()), StopReason::ToolUse)
            }
        };
        Ok(AiLogResponse {
            content: content.to_string(),
            tool_calls,
            stop_reason: Some(stop_reason),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// The limits a project set, with the links to their settings.
#[derive(Debug)]
pub(crate) struct Limits(pub(crate) AIAgentRunLimits);

impl Limits {
    fn time(source: AIRunTimeLimitSource) -> Arc<Self> {
        Arc::new(Self(AIAgentRunLimits {
            max_wall_clock_ms: u64::try_from(TIME.as_millis()).unwrap_or(u64::MAX),
            time_limit_source: source,
            ..AIAgentRunLimits::default()
        }))
    }
}

#[async_trait]
impl AiRunLimitsSource for Limits {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        self.0.clone()
    }

    fn settings_url(
        &self,
        project_id: &str,
        reason: AIRunStopReason,
        limits: &AIAgentRunLimits,
    ) -> Option<String> {
        run_limits_settings_url(Some(DASHBOARD), project_id, reason, limits)
    }
}

/// Reads of a project: each takes a while, and says what `answer` makes of its arguments.
struct Reads {
    takes: Duration,
    answer: fn(&Map<String, Value>) -> Result<String, String>,
    count: AtomicUsize,
}

impl Reads {
    fn new(
        takes: Duration,
        answer: fn(&Map<String, Value>) -> Result<String, String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            takes,
            answer,
            count: AtomicUsize::new(0),
        })
    }

    /// One row, at once.
    fn quick() -> Arc<Self> {
        Self::new(Duration::ZERO, |arguments| {
            Ok(format!("row {}", Value::Object(arguments.clone())))
        })
    }
}

impl std::fmt::Debug for Reads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reads").finish_non_exhaustive()
    }
}

#[async_trait]
impl ObservabilityToolExecutor for Reads {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        self.count.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.takes).await;
        let mut outcome = InMemoryObservabilityExecutor::with_defaults()
            .execute_observability_tool(project_id, tool_name, arguments)
            .await?;
        let read = (self.answer)(arguments);
        outcome.success = read.is_ok();
        outcome.row_count = read.is_ok().then_some(1);
        outcome.error_message = read.clone().err();
        outcome.text = read.unwrap_or_else(|error| error);
        Ok(outcome)
    }
}

/// Asked before each step whether the run was stopped: the `nth` time, that takes `LONGER`.
#[derive(Debug)]
struct SlowAt {
    nth: usize,
    asked: AtomicUsize,
}

#[async_trait]
impl CancellationProbe for SlowAt {
    async fn is_cancelled(&self) -> Result<bool, String> {
        if self.asked.fetch_add(1, Ordering::SeqCst) + 1 == self.nth {
            tokio::time::sleep(LONGER).await;
        }
        Ok(false)
    }
}

/// A run of `model` that reads with `reads` and ends as `end` says.
async fn run_with(
    model: &Arc<Scripted>,
    reads: &Arc<Reads>,
    end: RunEnd,
    change: impl FnOnce(&mut AgenticStepRunRequest),
) -> Result<AgenticStepRunResult, LlmError> {
    let project = Uuid::new_v4();
    let mut request = AgenticStepRunRequest::new(
        project.to_string(),
        "Ask AI Chat",
        vec![
            LLMMessage::system("You are OneUptime AI."),
            LLMMessage::user("Why does checkout fail?"),
        ],
        ProjectLlmBackend::request_provider_config(),
    );
    request.enable_observability_toolbox = true;
    request.inject_observability_instructions = false;
    request.run_end = end;
    change(&mut request);
    AgenticStepRunner::new(
        Arc::new(ProjectLlmBackend::new(
            Arc::clone(model) as Arc<dyn ProjectLlm>,
            ProjectLlmCallContext::new(project, "Ask AI Chat"),
        )),
        Arc::clone(reads) as Arc<dyn ObservabilityToolExecutor>,
    )
    .with_run_limits_source(Limits::time(AIRunTimeLimitSource::Project))
    .run(&request)
    .await
}

/// What the last request of a run its limit stopped looks like: no tools, all the time its
/// provider has, and the instruction to answer now, once.
fn assert_asked_to_answer(asked: &[AiLogRequest], limit: &str) {
    let Some(last) = asked.last() else {
        unreachable!("the model was asked");
    };
    assert!(last.tools.is_none(), "{last:?}");
    assert_eq!(last.request_timeout_in_ms, None);
    let told: Vec<&LLMMessage> = last
        .messages
        .iter()
        .filter(|message| {
            message.role == MessageRole::User && message.content.contains("Answer now with")
        })
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].content.starts_with(limit), "{told:?}");
    assert_eq!(
        last.messages.last().map(|last| &last.content),
        Some(&told[0].content)
    );
}

#[tokio::test]
async fn a_run_whose_time_passes_between_two_calls_answers_with_what_it_found() -> TestResult {
    let model = Arc::new(Scripted::new(vec![
        (Duration::ZERO, tool("search_logs", json!({ "page": 1 }))),
        // The answer takes longer than the run was given.
        (LONGER, Reply::Says(FOUND)),
    ]));
    let reads = Reads::quick();
    // Asked at the start, before the read, and before the next call.
    let result = run_with(&model, &reads, RunEnd::WithAnswer, |request| {
        request.is_cancelled = Some(Arc::new(SlowAt {
            nth: 3,
            asked: AtomicUsize::new(0),
        }));
    })
    .await?;
    assert!(result.success && result.has_ended(), "{result:?}");
    assert_eq!(result.content, FOUND);
    assert_eq!(result.stop_reason, Some(AIRunStopReason::TimeLimit));
    let note = result.stop_note.unwrap_or_default();
    assert!(
        note.starts_with("_") && note.contains(&format!("({DASHBOARD}/")),
        "{note}"
    );
    let asked = model.asked();
    assert_eq!((asked.len(), reads.count.load(Ordering::SeqCst)), (2, 1));
    // Every call has the time of the model's provider, not what is left of the run's.
    assert_eq!(asked[0].request_timeout_in_ms, None);
    assert!(asked[0].tools.is_some());
    assert_asked_to_answer(&asked, "This run has reached its time limit of 1 minute.");
    Ok(())
}

#[tokio::test]
async fn a_run_whose_time_passes_during_a_read_starts_no_other_and_answers() -> TestResult {
    let model = Arc::new(Scripted::new(vec![
        (
            Duration::ZERO,
            Reply::Tools(vec![
                ("search_logs", json!({ "page": 1 })),
                ("search_logs", json!({ "page": 2 })),
            ]),
        ),
        (LONGER, Reply::Says(FOUND)),
    ]));
    let reads = Reads::new(LONGER, |_| Ok("the pool is exhausted".to_string()));
    let result = run_with(&model, &reads, RunEnd::WithAnswer, |_| {}).await?;
    assert_eq!(result.content, FOUND);
    assert_eq!(result.stop_reason, Some(AIRunStopReason::TimeLimit));
    assert_eq!(reads.count.load(Ordering::SeqCst), 1);
    let asked = model.asked();
    assert_asked_to_answer(&asked, "This run has reached its time limit of 1 minute.");
    let answers: Vec<&str> = asked[1]
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .map(|message| message.content.as_str())
        .collect();
    assert!(answers[0].contains("the pool is exhausted"), "{answers:?}");
    assert_eq!(
        answers[1],
        "Skipped: this run has reached its time limit of 1 minute. Answer with the data you already have."
    );
    Ok(())
}

#[tokio::test]
async fn a_run_whose_time_passes_while_the_model_answers_keeps_the_answer() -> TestResult {
    // It asks for another read: that is not made, and it is asked to answer.
    let model = Arc::new(Scripted::new(vec![
        (Duration::ZERO, tool("search_logs", json!({ "page": 1 }))),
        (LONGER, tool("search_logs", json!({ "page": 2 }))),
        (LONGER, Reply::Says(FOUND)),
    ]));
    let reads = Reads::quick();
    let result = run_with(&model, &reads, RunEnd::WithAnswer, |_| {}).await?;
    assert_eq!(result.content, FOUND);
    assert_eq!(result.stop_reason, Some(AIRunStopReason::TimeLimit));
    assert_eq!(reads.count.load(Ordering::SeqCst), 1);
    assert_asked_to_answer(
        &model.asked(),
        "This run has reached its time limit of 1 minute.",
    );

    // It answers: no limit stopped it, and nothing says so. Cut off at the output length limit,
    // the answer is finished.
    let model = Arc::new(Scripted::new(vec![
        (LONGER, Reply::SaysFirst("Checkout fails since")),
        (LONGER, Reply::Says(" its pool is exhausted.")),
    ]));
    let result = run_with(&model, &reads, RunEnd::WithAnswer, |_| {}).await?;
    assert_eq!(
        result.content,
        "Checkout fails since its pool is exhausted."
    );
    assert_eq!((result.stop_reason, result.stop_note), (None, None));
    Ok(())
}

/// Gives a step of a workflow its time, and no other limit.
fn step_time(request: &mut AgenticStepRunRequest) {
    request.max_wall_clock_ms = Some(STEP_TIME_MS);
    whole_time(request);
}

#[tokio::test]
async fn a_step_of_a_workflow_keeps_to_its_time() -> TestResult {
    // It reads, and then the model takes this long to answer.
    let answers_after = |takes: Duration| {
        Arc::new(Scripted::new(vec![
            (Duration::ZERO, tool("search_logs", json!({ "page": 1 }))),
            (takes, Reply::Says(FOUND)),
        ]))
    };
    // Its time is up between two calls: it asks the model nothing more.
    let model = answers_after(Duration::ZERO);
    let result = run_with(&model, &Reads::quick(), RunEnd::AtTimeLimit, |request| {
        step_time(request);
        request.is_cancelled = Some(Arc::new(SlowAt {
            nth: 3,
            asked: AtomicUsize::new(0),
        }));
    })
    .await?;
    assert!(!result.success && result.has_ended(), "{result:?}");
    assert_eq!(result.content, "");
    assert_eq!(result.stop_reason, Some(AIRunStopReason::TimeLimit));
    assert_eq!(model.asked().len(), 1);

    // Each call of the model is given what is left, no more.
    let model = answers_after(LONGER);
    let result = run_with(&model, &Reads::quick(), RunEnd::AtTimeLimit, step_time).await?;
    assert_eq!((result.content.as_str(), result.stop_reason), (FOUND, None));
    let calls = model.asked();
    assert_eq!(calls.len(), 2);
    for call in &calls {
        let given = call.request_timeout_in_ms.unwrap_or(u64::MAX);
        assert!(given <= STEP_TIME_MS, "{given}");
    }

    // The step fails when that was not enough.
    let model = answers_after(Duration::from_secs(60));
    let result = run_with(&model, &Reads::quick(), RunEnd::AtTimeLimit, step_time).await;
    assert!(result.is_err(), "{result:?}");
    Ok(())
}

#[tokio::test]
async fn a_run_at_a_cap_of_its_project_answers_with_what_it_found() -> TestResult {
    let read = || (Duration::ZERO, tool("search_logs", json!({ "page": 1 })));
    let capped = |change: fn(&mut AIAgentRunLimits)| {
        move |request: &mut AgenticStepRunRequest| {
            let mut limits = AIAgentRunLimits::default();
            change(&mut limits);
            request.run_limits = Some(limits);
        }
    };

    // One call of the model: it is the answer, and the run says that it was its last.
    let model = Arc::new(Scripted::new(vec![(Duration::ZERO, Reply::Says(FOUND))]));
    let one_call = capped(|limits| limits.max_llm_calls = Some(1));
    let result = run_with(&model, &Reads::quick(), RunEnd::WithAnswer, one_call).await?;
    assert_eq!(result.content, FOUND);
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ModelCalls));
    assert_asked_to_answer(
        &model.asked(),
        "This is the last model call this run may make: the project allows 1 model call per run.",
    );

    // The call that would reach the cap of tokens is the answer.
    let model = Arc::new(Scripted::new(vec![read(), (LONGER, Reply::Says(FOUND))]));
    let tokens = capped(|limits| limits.max_tokens = Some(150));
    let result = run_with(&model, &Reads::quick(), RunEnd::WithAnswer, tokens).await?;
    assert_eq!(result.content, FOUND);
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Tokens));
    assert_eq!(model.asked().len(), 2);

    // One call passed it already: the run is over, and its note stands for its answer.
    let model = Arc::new(Scripted::new(vec![read(), read()]));
    let passed = capped(|limits| limits.max_tokens = Some(100));
    let result = run_with(&model, &Reads::quick(), RunEnd::WithAnswer, passed).await?;
    assert_eq!((result.content.as_str(), result.success), ("", false));
    assert!(
        result.has_ended() && result.stop_note.is_some(),
        "{result:?}"
    );
    assert_eq!(model.asked().len(), 1);

    // A cut-off answer is finished only as far as the cap goes.
    let model = Arc::new(Scripted::new(vec![
        read(),
        (Duration::ZERO, Reply::SaysFirst("Checkout fails since")),
        (Duration::ZERO, Reply::Says(" its pool is exhausted.")),
    ]));
    let two_calls = capped(|limits| limits.max_llm_calls = Some(2));
    let result = run_with(&model, &Reads::quick(), RunEnd::WithAnswer, two_calls).await?;
    assert_eq!(result.content, "Checkout fails since");
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ModelCalls));
    Ok(())
}

/// Gives a run the default limits of a project: two hours, and nothing else.
fn whole_time(request: &mut AgenticStepRunRequest) {
    request.run_limits = Some(AIAgentRunLimits::default());
}

#[tokio::test]
async fn a_run_with_no_cap_makes_every_call_it_needs() -> TestResult {
    let page = |page: u32| ("search_logs", json!({ "page": page }));
    let one_a_round = (1..=200).map(|at| Reply::Tools(vec![page(at)])).collect();
    let all_at_once = vec![Reply::Tools((1..=250).map(page).collect())];
    for (calls, replies) in [(200, one_a_round), (250, all_at_once)] {
        let replies: Vec<Reply> = replies;
        let mut script: Vec<(Duration, Reply)> = replies
            .into_iter()
            .map(|reply| (Duration::ZERO, reply))
            .collect();
        script.push((Duration::ZERO, Reply::Says(FOUND)));
        // Millions of tokens do not stop it either.
        let model = Arc::new(Scripted {
            tokens: 5_000_000,
            ..Scripted::new(script)
        });
        let reads = Reads::quick();
        let result = run_with(&model, &reads, RunEnd::WithAnswer, whole_time).await?;
        assert_eq!((result.content.as_str(), result.stop_reason), (FOUND, None));
        assert_eq!(result.stop_note, None);
        assert_eq!(reads.count.load(Ordering::SeqCst), calls);
        assert_eq!(result.tool_call_count, u64::try_from(calls)?);
    }
    Ok(())
}

#[tokio::test]
async fn a_batch_stops_at_the_projects_cap_of_tool_calls_and_the_run_answers() -> TestResult {
    // The run's time is enough for its reads, also on a busy machine, and not for its answer.
    let time = Duration::from_secs(4);
    let max_wall_clock_ms = u64::try_from(time.as_millis())?;
    let page = |page: u32| ("search_logs", json!({ "page": page }));
    let model = Arc::new(Scripted::new(vec![
        (Duration::ZERO, Reply::Tools((1..=5).map(page).collect())),
        // Cut off at the output length limit, its answer is finished: neither the cap of tool
        // calls nor the time keeps it from that.
        (time, Reply::SaysFirst("Checkout fails since")),
        (Duration::ZERO, Reply::Says(" its pool is exhausted.")),
    ]));
    let reads = Reads::quick();
    let result = run_with(&model, &reads, RunEnd::WithAnswer, |request| {
        request.run_limits = Some(AIAgentRunLimits {
            max_tool_calls: Some(3),
            max_wall_clock_ms,
            ..AIAgentRunLimits::default()
        });
    })
    .await?;
    assert_eq!(
        result.content,
        "Checkout fails since its pool is exhausted."
    );
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ToolCalls));
    assert!(result
        .stop_note
        .is_some_and(|note| note.contains("3 tool calls")));
    assert_eq!(reads.count.load(Ordering::SeqCst), 3);
    let asked = model.asked();
    assert_eq!(asked.len(), 3);
    let skipped = asked[1]
        .messages
        .iter()
        .filter(|message| {
            message.role == MessageRole::Tool
                && message.content
                    == "Skipped: this run has made 3 tool calls, the most the project allows per run. Answer with the data you already have."
        })
        .count();
    assert_eq!(skipped, 2);
    assert_asked_to_answer(
        &asked[..2],
        "This run has made 3 tool calls, the most the project allows per run.",
    );
    assert!(asked[2].tools.is_none());
    Ok(())
}

/// What a long page repeats.
const LINE: &str = "checkout is slow. ";

/// A long page of the logs, another for each page asked for.
fn long_page(arguments: &Map<String, Value>) -> Result<String, String> {
    let page = Value::Object(arguments.clone()).to_string();
    Ok(format!("{page}: {}", LINE.repeat(2_160)))
}

fn pages(pages: impl IntoIterator<Item = u32>) -> Vec<(Duration, Reply)> {
    let mut replies: Vec<(Duration, Reply)> = pages
        .into_iter()
        .map(|page| (Duration::ZERO, tool("search_logs", json!({ "page": page }))))
        .collect();
    replies.push((Duration::ZERO, Reply::Says(FOUND)));
    replies
}

const IN_CIRCLES: &str = "returned only results you had already seen";

/// Whether any request of a run told the model that it goes in circles.
fn told_of_circles(asked: &[AiLogRequest]) -> bool {
    asked
        .iter()
        .flat_map(|request| &request.messages)
        .any(|message| message.content.contains(IN_CIRCLES))
}

#[tokio::test]
async fn a_run_that_reads_much_leaves_its_oldest_results_out_and_may_read_them_again() -> TestResult
{
    // Three pages read again, one a round, once they were left out.
    let model = Arc::new(Scripted::new(pages((1..=10).chain(1..=3))));
    let reads = Reads::new(Duration::ZERO, long_page);
    let result = run_with(&model, &reads, RunEnd::WithAnswer, whole_time).await?;
    assert_eq!((result.content.as_str(), result.stop_reason), (FOUND, None));
    assert_eq!(reads.count.load(Ordering::SeqCst), 13);
    let asked = model.asked();
    let lengths: Vec<usize> = asked.iter().map(length_of).collect();
    assert!(
        lengths.iter().all(|length| *length <= 300_000),
        "{lengths:?}"
    );
    // It was cut back well below that, so that most calls only add to the conversation.
    let cuts = lengths.windows(2).filter(|pair| pair[1] < pair[0]).count();
    assert!((1..=3).contains(&cuts), "{lengths:?}");
    assert!(!told_of_circles(&asked));
    let last = asked.last().ok_or("the model was asked")?;
    let results: Vec<&LLMMessage> = last
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .collect();
    assert_eq!(results.len(), 13, "each call keeps its answer");
    assert!(results[0]
        .content
        .starts_with("[Earlier tool result elided to keep this investigation within"));
    assert!(results[11].content.contains(LINE) && results[12].content.contains(LINE));

    // A call whose answer is still there is a circle, the conversation cut or not: told so after
    // three rounds with nothing new, stopped after five.
    let model = Arc::new(Scripted::new(pages((1..=8).chain([9; 6]))));
    let result = run_with(&model, &reads, RunEnd::WithAnswer, whole_time).await?;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Loop));
    assert_eq!(result.content, FOUND);
    assert!(told_of_circles(&model.asked()));

    // The same call that fails the same way is stopped at the third, even where its errors were
    // left out in between.
    let failing = Reads::new(Duration::ZERO, |arguments| {
        if arguments.get("page").and_then(Value::as_u64) == Some(0) {
            return Err("Error: the query timed out. ".repeat(1_300));
        }
        long_page(arguments)
    });
    let failures = [0, 1, 2, 3, 4, 5, 6, 7, 0, 8, 9, 10, 11, 12, 0, 13, 14];
    let model = Arc::new(Scripted::new(pages(failures)));
    let result = run_with(&model, &failing, RunEnd::WithAnswer, whole_time).await?;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Loop));
    assert_eq!(failing.count.load(Ordering::SeqCst), 15);
    Ok(())
}

#[tokio::test]
async fn the_same_call_that_returns_something_new_is_no_circle() -> TestResult {
    static ROLLOUT: AtomicUsize = AtomicUsize::new(0);
    let reads = Reads::new(Duration::ZERO, |_| {
        let ready = ROLLOUT.fetch_add(1, Ordering::SeqCst);
        Ok(format!("{ready} of 12 pods are ready"))
    });
    let model = Arc::new(Scripted::new(pages([1; 12])));
    let result = run_with(&model, &reads, RunEnd::WithAnswer, whole_time).await?;
    assert_eq!((result.content.as_str(), result.stop_reason), (FOUND, None));
    assert_eq!(reads.count.load(Ordering::SeqCst), 12);
    assert!(!told_of_circles(&model.asked()));
    Ok(())
}

/// A project whose checkout has an incident, on PostgreSQL.
pub(crate) struct Shop {
    pub(crate) pool: PgPool,
    pub(crate) project: Uuid,
    pub(crate) incident: Uuid,
}

impl Shop {
    pub(crate) async fn new(pool: PgPool) -> Result<Self, Failure> {
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug, "enableAi") VALUES (1, 'Shop', $1, TRUE)
               RETURNING "_id""#,
        )
        .bind(format!("shop-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        let state: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
               VALUES (1, $1, 'Investigating', 'investigating', '#ef4444', 1, TRUE) RETURNING "_id""#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let severity: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING "_id""#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let incident: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, 'Checkout is down', $2, $3, $4) RETURNING "_id""#,
        )
        .bind(project)
        .bind(format!("checkout-{}", Uuid::new_v4().simple()))
        .bind(state)
        .bind(severity)
        .fetch_one(&pool)
        .await?;
        crate::shared_reads::install();
        Ok(Self {
            pool,
            project,
            incident,
        })
    }

    /// An investigation of the incident, taken by a worker.
    pub(crate) async fn investigation(&self) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
               VALUES (1, $1, 'Investigation', 'Running', $2, now()) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(self.incident)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Runs `run` to its end, with `model` and `limits`.
    pub(crate) async fn work_on(
        &self,
        run: Option<Uuid>,
        model: &Arc<Scripted>,
        limits: &Arc<Limits>,
    ) -> Result<ExecutedInvestigationResult, String> {
        let services = QueuedRunServices {
            pool: self.pool.clone(),
            clickhouse: None,
            project_llm: Arc::clone(model) as Arc<dyn ProjectLlm>,
            run_limits: Arc::clone(limits) as Arc<dyn AiRunLimitsSource>,
            external_mcp: None,
            model_service: None,
            remediation: None,
            recording_sample_percent: 0,
        };
        execute_queued_ai_run(&services, run, None, None).await
    }

    /// The report on the incident's timeline.
    pub(crate) async fn report(&self) -> Result<Option<String>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
                WHERE "incidentId" = $1 AND "feedInfoInMarkdown" LIKE '%Investigated automatically%'"#,
        )
        .bind(self.incident)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// How a run ended: its status, which attempt it was on, and its error.
    pub(crate) async fn end_of(&self, run: Uuid) -> Result<(String, i32, Option<String>), Failure> {
        Ok(sqlx::query_as(
            r#"SELECT status, COALESCE("attemptCount", 0), "errorMessage" FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What the run's activity warns of.
    async fn warnings(&self, run: Uuid) -> Result<Vec<String>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "resultSummary"->>'message' FROM "AIRunEvent"
                WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog'
                  AND "resultSummary"->>'severity' = 'Warning'"#,
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// When the time of an investigation passes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum When {
    BetweenTwoCalls,
    DuringARead,
    WhileTheModelAnswers,
}

/// Holds the project's monitors as the model is asked first, past the run's time: the read it
/// asks for waits for them.
#[derive(Debug)]
struct MonitorsAreHeld(PgPool);

#[async_trait]
impl OnCall for MonitorsAreHeld {
    async fn asked(&self, nth: usize) -> Result<(), sqlx::Error> {
        if nth == 1 {
            let mut held = self.0.begin().await?;
            sqlx::query(r#"LOCK TABLE "Monitor" IN ACCESS EXCLUSIVE MODE"#)
                .execute(&mut *held)
                .await?;
            tokio::spawn(async move {
                tokio::time::sleep(LONGER).await;
                held.rollback().await
            });
        }
        Ok(())
    }
}

/// An investigation that reaches its time limit posts what it found under the incident, with the
/// note that names the limit and links to it; it is completed, and not started again.
async fn investigates_past(when: When, source: AIRunTimeLimitSource) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let read = tool("query_monitors", json!({}));
    let mut model = Scripted::new(match when {
        When::WhileTheModelAnswers => vec![
            (Duration::ZERO, read),
            (LONGER, tool("query_monitors", json!({ "query": "more" }))),
            (LONGER, Reply::Says(FOUND)),
        ],
        _ => vec![(Duration::ZERO, read), (LONGER, Reply::Says(FOUND))],
    });
    match when {
        When::DuringARead => model.on_call = Some(Arc::new(MonitorsAreHeld(pool.clone()))),
        When::BetweenTwoCalls => {
            // Writing down that a read is done takes past the run's time.
            for sql in [
                r#"CREATE FUNCTION slow_line() RETURNS trigger LANGUAGE plpgsql AS
                   $$ BEGIN PERFORM pg_sleep(1.0); RETURN NEW; END $$"#,
                r#"CREATE TRIGGER slow_line BEFORE INSERT ON "AIRunEvent" FOR EACH ROW
                   WHEN (NEW."eventType" = 'ToolCallCompleted') EXECUTE FUNCTION slow_line()"#,
            ] {
                sqlx::query(sql).execute(&pool).await?;
            }
        }
        When::WhileTheModelAnswers => {}
    }
    let model = Arc::new(model);
    let limits = Limits::time(source);
    let run = shop.investigation().await?;
    let done = shop.work_on(Some(run), &model, &limits).await?;
    assert_eq!(done.analysis, FOUND, "{when:?}");
    assert_asked_to_answer(
        &model.asked(),
        "This run has reached its time limit of 1 minute.",
    );

    let (location, link) = match source {
        AIRunTimeLimitSource::IncidentInvestigation => (
            INCIDENT_AI_INVESTIGATION_LIMITS_LOCATION,
            "incidents/ai/settings#InvestigationLimits",
        ),
        _ => (
            PROJECT_AI_RUN_LIMITS_LOCATION,
            "settings/ai-features#LimitsPerRun",
        ),
    };
    let report = shop.report().await?.ok_or("a report is posted")?;
    let link = format!(
        "Change it in [{location}]({DASHBOARD}/{}/{link})._",
        shop.project
    );
    let note_at = report.find(&link).ok_or_else(|| report.clone())?;
    assert!(
        report.find(FOUND).is_some_and(|at| at < note_at),
        "{report}"
    );
    assert!(
        report
            .find("**Evidence checked**")
            .is_some_and(|at| at > note_at),
        "{report}"
    );
    let warnings = shop.warnings(run).await?;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].ends_with(&format!("Change it in {location}.")),
        "{warnings:?}"
    );

    // Completed, with nothing left to try again.
    assert_eq!(shop.end_of(run).await?, ("Completed".to_string(), 0, None));
    let calls = model.asked().len();
    let _ = shop.work_on(None, &model, &limits).await;
    assert_eq!(model.asked().len(), calls);
    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1"#)
        .bind(shop.project)
        .fetch_one(&pool)
        .await?;
    assert_eq!(runs, 1);
    Ok(())
}

#[tokio::test]
async fn an_investigation_past_the_incidents_limit_between_two_calls_reports() -> TestResult {
    investigates_past(
        When::BetweenTwoCalls,
        AIRunTimeLimitSource::IncidentInvestigation,
    )
    .await
}

#[tokio::test]
async fn an_investigation_past_the_projects_limit_between_two_calls_reports() -> TestResult {
    investigates_past(When::BetweenTwoCalls, AIRunTimeLimitSource::Project).await
}

#[tokio::test]
async fn an_investigation_past_the_incidents_limit_during_a_read_reports() -> TestResult {
    investigates_past(
        When::DuringARead,
        AIRunTimeLimitSource::IncidentInvestigation,
    )
    .await
}

#[tokio::test]
async fn an_investigation_past_the_projects_limit_during_a_read_reports() -> TestResult {
    investigates_past(When::DuringARead, AIRunTimeLimitSource::Project).await
}

#[tokio::test]
async fn an_investigation_past_the_incidents_limit_while_the_model_answers_reports() -> TestResult {
    investigates_past(
        When::WhileTheModelAnswers,
        AIRunTimeLimitSource::IncidentInvestigation,
    )
    .await
}

#[tokio::test]
async fn an_investigation_past_the_projects_limit_while_the_model_answers_reports() -> TestResult {
    investigates_past(When::WhileTheModelAnswers, AIRunTimeLimitSource::Project).await
}

/// A run whose limit left it no call to answer with is over all the same: the note stands for
/// the analysis, and nobody is asked to judge an analysis there is none of.
#[tokio::test]
async fn an_investigation_that_could_write_nothing_posts_the_note() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool).await?;
    let read = (Duration::ZERO, tool("query_monitors", json!({})));
    let model = Arc::new(Scripted {
        tokens: 5_000,
        ..Scripted::new(vec![read])
    });
    let limits = Arc::new(Limits(AIAgentRunLimits {
        max_tokens: Some(1_000),
        ..AIAgentRunLimits::default()
    }));
    let run = shop.investigation().await?;
    let done = shop.work_on(Some(run), &model, &limits).await?;
    assert_eq!((done.analysis.as_str(), done.tldr), ("", None));
    let report = shop.report().await?.ok_or("a report is posted")?;
    let note = format!("limit of 1,000 tokens per run. Change it in [{PROJECT_AI_RUN_LIMITS_LOCATION}]({DASHBOARD}/{}/settings/ai-features#LimitsPerRun)._", shop.project);
    assert!(report.contains(&note), "{report}");
    assert_eq!(shop.end_of(run).await?, ("Completed".to_string(), 0, None));
    Ok(())
}

/// Thirty answers of 15,000 characters each are more than a model takes in at once: every
/// request stays within its size, and the investigation ends with its report.
#[tokio::test]
async fn an_investigation_with_thirty_long_answers_ends_with_a_report() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    sqlx::query(
        r#"WITH down AS (
             INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority)
             VALUES (1, $1, rpad('No customer can pay, ', 100, 'and '), 'down', '#ef4444', 1)
             RETURNING "_id"
           )
           INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           SELECT 1, $1, 'Area ' || to_char(area, 'FM00') || ' ' || rpad(at || ' ', 90, 'checkout '),
                  $1 || '-' || area || '-' || at, 'Manual', down."_id"
             FROM generate_series(1, 30) area, generate_series(1, 50) at, down"#,
    )
    .bind(shop.project)
    .execute(&pool)
    .await?;
    let mut replies: Vec<(Duration, Reply)> = (1..=30)
        .map(|area| {
            let read = json!({ "nameSearch": format!("Area {area:02}"), "limit": 50 });
            (Duration::ZERO, tool("query_monitors", read))
        })
        .collect();
    replies.push((
        Duration::ZERO,
        Reply::Says("**Summary** — every area is down [C1][C30]."),
    ));
    let model = Arc::new(Scripted::new(replies));
    let limits = Arc::new(Limits(AIAgentRunLimits::default()));
    let run = shop.investigation().await?;
    let done = shop.work_on(Some(run), &model, &limits).await?;
    assert_eq!(done.tool_calls, 30);

    let asked = model.asked();
    assert_eq!(asked.len(), 31);
    let lengths: Vec<usize> = asked.iter().map(length_of).collect();
    assert!(
        lengths.iter().all(|length| *length <= 300_000),
        "{lengths:?}"
    );
    // Without a cut the last of them would hold them all.
    let read: usize = lengths
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]))
        .sum();
    assert!(read > 400_000, "{read}");
    let last = asked.last().ok_or("the model was asked")?;
    let note = "[Earlier tool result elided (C1) to keep this investigation within the model's context window — it was ";
    let first = last
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Tool)
        .ok_or("the first result keeps its place")?;
    assert!(first.content.starts_with(note), "{}", first.content);
    assert!(first
        .content
        .contains("Citations to C1 you already wrote stay valid."));
    // What it wrote of a result that was left out is still cited in the report.
    let report = shop.report().await?.ok_or("a report is posted")?;
    assert!(
        report.contains("every area is down [C1]\u{2060}[C30]."),
        "{report}"
    );
    assert!(report.contains("- **[C1]** "), "{report}");
    assert_eq!(shop.end_of(run).await?, ("Completed".to_string(), 0, None));
    Ok(())
}

/// The triage of an insight ends the same way: its page shows what it found, with the note.
#[tokio::test]
async fn a_triage_past_its_time_keeps_what_it_found_on_the_insight() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let insight: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIInsight" (version, "projectId", "insightType", title, "detailMarkdown", severity, status,
                                    fingerprint, "firstSeenAt", "lastSeenAt")
           VALUES (1, $1, 'ErrorLogSpike', 'Errors in checkout', 'More errors than before.', 'High', 'Triaging', 'f-1', now(), now())
           RETURNING "_id""#,
    )
    .bind(shop.project)
    .fetch_one(&pool)
    .await?;
    // As the server queues it: the run names its insight, and the insight its run.
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "startedAt", "triggeredByAiInsightId")
           VALUES (1, $1, 'Investigation', 'Running', now(), $2) RETURNING "_id""#,
    )
    .bind(shop.project)
    .bind(insight)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"UPDATE "AIInsight" SET "triageAiRunId" = $2 WHERE "_id" = $1"#)
        .bind(insight)
        .bind(run)
        .execute(&pool)
        .await?;
    let model = Arc::new(Scripted::new(vec![
        (LONGER, tool("query_monitors", json!({}))),
        (
            LONGER,
            Reply::Says("The pool leaks connections.\n\nClassification: code-fault"),
        ),
    ]));
    let limits = Limits::time(AIRunTimeLimitSource::Project);
    shop.work_on(Some(run), &model, &limits).await?;
    assert_asked_to_answer(
        &model.asked(),
        "This run has reached its time limit of 1 minute.",
    );
    let (triage, class): (String, String) = sqlx::query_as(
        r#"SELECT "triageSummaryMarkdown", classification FROM "AIInsight" WHERE "_id" = $1"#,
    )
    .bind(insight)
    .fetch_one(&pool)
    .await?;
    assert_eq!(class, "code-fault");
    assert!(triage.contains("The pool leaks connections."), "{triage}");
    assert!(
        triage.contains(&format!("Change it in [{PROJECT_AI_RUN_LIMITS_LOCATION}](")),
        "{triage}"
    );
    assert_eq!(shop.end_of(run).await?, ("Completed".to_string(), 0, None));
    Ok(())
}

//! How a run ends when a limit stops it: the one place that says, before each call of the
//! model, whether the run goes on, answers now or is over.

use super::runner::{signed_ms, AgenticStepRunRequest, MIN_REMAINING_MS_FOR_LLM_CALL};
use super::{MAX_AGENTIC_MAX_STEPS, MIN_AGENTIC_MAX_STEPS};
use crate::governance::{AIAgentRunLimits, AIAgentRunUsage, AIRunStopReason};

/// What a run does when its time is up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RunEnd {
    /// It is over, and no call of the model outlasts the time: a step of a workflow or a
    /// runbook, which the steps after it wait for.
    #[default]
    AtTimeLimit,
    /// It reads no more and answers with what it found: one more call of the model, without
    /// tools, which takes the time the model's provider is given. For a run whose answer somebody
    /// waits for: an investigation, an answer of Ask AI or in a chat app, a round of a fix.
    WithAnswer,
}

/// What a run does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NextCall {
    /// It asks the model, which may use its tools.
    WithTools,
    /// It asks the model to answer, without tools; with the limit just reached, which the model
    /// is told of.
    Answer(Option<AIRunStopReason>),
    /// It asks the model nothing more.
    Over(AIRunStopReason),
}

/// The limits a run keeps to: of its project's and its own, the lower of each.
#[derive(Debug, Clone)]
pub(super) struct RunBounds {
    pub(super) limits: AIAgentRunLimits,
    /// When its time is up, in epoch milliseconds.
    pub(super) deadline_at_ms: i64,
    project: AIAgentRunLimits,
    started_at_ms: i64,
    end: RunEnd,
    /// Whether the run gives its calls of the model a time of their own.
    times_its_calls: bool,
    /// Whether the run itself asks its model no more than once.
    asks_once: bool,
}

impl RunBounds {
    /// The limits of the run of `request` that started at `started_at_ms`.
    pub(super) fn of(request: &AgenticStepRunRequest, started_at_ms: i64) -> Self {
        let project = request.run_limits.clone().unwrap_or_default();
        let lower = |a: Option<u64>, b: Option<u64>| [a, b].into_iter().flatten().min();
        let steps = request
            .max_steps
            .map(|steps| u64::from(steps.clamp(MIN_AGENTIC_MAX_STEPS, MAX_AGENTIC_MAX_STEPS)));
        let own_deadlines = [
            request
                .max_wall_clock_ms
                .map(|ms| started_at_ms.saturating_add(signed_ms(ms))),
            request.deadline_at_ms,
        ];
        let deadline_at_ms = own_deadlines
            .into_iter()
            .flatten()
            .fold(project.deadline_at_ms(started_at_ms), i64::min);
        let limits = AIAgentRunLimits {
            max_llm_calls: lower(project.max_llm_calls, steps),
            max_tool_calls: lower(project.max_tool_calls, request.max_tool_calls),
            max_tokens: lower(project.max_tokens, request.max_total_tokens),
            max_wall_clock_ms: u64::try_from(deadline_at_ms.saturating_sub(started_at_ms))
                .unwrap_or(0)
                .max(1),
            time_limit_source: project.time_limit_source,
        };
        Self {
            limits,
            deadline_at_ms,
            project,
            started_at_ms,
            end: request.run_end,
            times_its_calls: request.request_timeout_in_ms.is_some(),
            asks_once: steps == Some(1),
        }
    }

    /// Whether the limit reached is one the project set, whose setting a note may link.
    pub(super) fn is_the_projects(&self, reason: AIRunStopReason) -> bool {
        let held = |project: Option<u64>, own: Option<u64>| project.is_some() && project == own;
        match reason {
            AIRunStopReason::ModelCalls => {
                held(self.project.max_llm_calls, self.limits.max_llm_calls)
            }
            AIRunStopReason::ToolCalls => {
                held(self.project.max_tool_calls, self.limits.max_tool_calls)
            }
            AIRunStopReason::Tokens => held(self.project.max_tokens, self.limits.max_tokens),
            AIRunStopReason::TimeLimit => {
                self.project.deadline_at_ms(self.started_at_ms) <= self.deadline_at_ms
            }
            AIRunStopReason::Loop => true,
        }
    }

    /// When each call of the model must be done by; none when it may outlast the run's time.
    pub(super) fn call_deadline_at_ms(&self) -> Option<i64> {
        (self.end == RunEnd::AtTimeLimit).then_some(self.deadline_at_ms)
    }

    /// What the run does next, having used `usage`: `stopped` by a limit before, or finishing an
    /// answer that was cut off (`continues`).
    pub(super) fn next_call(
        &self,
        usage: &AIAgentRunUsage,
        stopped: Option<AIRunStopReason>,
        continues: bool,
        now_ms: i64,
    ) -> NextCall {
        let ends_at_time_limit = self.end == RunEnd::AtTimeLimit;
        let has_no_time_left =
            self.deadline_at_ms.saturating_sub(now_ms) < MIN_REMAINING_MS_FOR_LLM_CALL;
        if continues {
            // Finishing an answer takes calls too, and none past a cap of the project.
            return match self.limits.continuation_stop_reason(usage) {
                Some(cap) => NextCall::Over(cap),
                None if ends_at_time_limit && self.times_its_calls && has_no_time_left => {
                    NextCall::Over(AIRunStopReason::TimeLimit)
                }
                None => NextCall::Answer(None),
            };
        }
        if stopped.is_some() {
            return NextCall::Answer(None);
        }
        if ends_at_time_limit && has_no_time_left {
            return NextCall::Over(AIRunStopReason::TimeLimit);
        }
        if self.asks_once && usage.llm_call_count == 0 {
            // It answers in that call and is told of no limit. A run that its project allows no
            // more than one call says so, as with every other limit.
            return NextCall::Answer(None);
        }
        match self.limits.stop_decision(usage, self.started_at_ms, now_ms) {
            None => NextCall::WithTools,
            Some(decision) if decision.may_answer => NextCall::Answer(Some(decision.reason)),
            Some(decision) => NextCall::Over(decision.reason),
        }
    }

    /// Why a call of a tool may not run any more.
    pub(super) fn tool_refusal(&self, tool_calls: u64, now_ms: i64) -> Option<AIRunStopReason> {
        self.limits
            .tool_call_refusal(tool_calls, self.started_at_ms, now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_llm_backend::ProjectLlmBackend;

    const MINUTE_MS: i64 = 60_000;

    /// The bounds of a run that starts at zero.
    fn bounds(end: RunEnd, change: impl FnOnce(&mut AgenticStepRunRequest)) -> RunBounds {
        let provider = ProjectLlmBackend::request_provider_config();
        let mut request = AgenticStepRunRequest::new("p1", "Ask AI Chat", Vec::new(), provider);
        request.run_end = end;
        change(&mut request);
        RunBounds::of(&request, 0)
    }

    /// What a run has used that called its model `calls` times.
    fn used(calls: u64) -> AIAgentRunUsage {
        AIAgentRunUsage {
            llm_call_count: calls,
            tool_call_count: calls,
            token_count: calls * 100,
            last_call_token_count: 100,
        }
    }

    #[test]
    fn a_run_with_no_limit_set_keeps_its_tools_for_two_hours_then_answers() {
        let run = bounds(RunEnd::WithAnswer, |_| {});
        let next = |now_ms| run.next_call(&used(400), None, false, now_ms);
        assert_eq!(next(115 * MINUTE_MS), NextCall::WithTools);
        assert_eq!(next(120 * MINUTE_MS - 1), NextCall::WithTools);
        let answer = NextCall::Answer(Some(AIRunStopReason::TimeLimit));
        assert_eq!(next(120 * MINUTE_MS), answer);
        assert_eq!(next(180 * MINUTE_MS), answer);
        // No call has to be done by then, and none runs a tool after it.
        assert_eq!(run.call_deadline_at_ms(), None);
        assert_eq!(run.tool_refusal(400, 115 * MINUTE_MS), None);
        assert_eq!(
            run.tool_refusal(400, 120 * MINUTE_MS),
            Some(AIRunStopReason::TimeLimit)
        );
        // Told once, it answers; and an answer that was cut off is finished.
        let stopped = Some(AIRunStopReason::TimeLimit);
        let late = 121 * MINUTE_MS;
        assert_eq!(
            run.next_call(&used(401), stopped, false, late),
            NextCall::Answer(None)
        );
        assert_eq!(
            run.next_call(&used(402), stopped, true, late),
            NextCall::Answer(None)
        );
    }

    #[test]
    fn a_step_of_a_workflow_is_over_once_too_little_time_is_left_to_ask() {
        let step = bounds(RunEnd::AtTimeLimit, |request| {
            request.max_wall_clock_ms = Some(60_000);
        });
        assert_eq!(step.call_deadline_at_ms(), Some(MINUTE_MS));
        let next = |now_ms| step.next_call(&used(3), None, false, now_ms);
        let last_moment = MINUTE_MS - MIN_REMAINING_MS_FOR_LLM_CALL;
        assert_eq!(next(last_moment), NextCall::WithTools);
        let over = NextCall::Over(AIRunStopReason::TimeLimit);
        assert_eq!(next(last_moment + 1), over);
        assert_eq!(next(2 * MINUTE_MS), over);
    }

    #[test]
    fn a_run_of_one_call_is_told_of_no_limit_unless_the_project_allows_no_more() {
        for end in [RunEnd::AtTimeLimit, RunEnd::WithAnswer] {
            let asks_once = bounds(end, |request| request.max_steps = Some(1));
            assert_eq!(
                asks_once.next_call(&used(0), None, false, 0),
                NextCall::Answer(None)
            );
            let allowed_one = bounds(end, |request| {
                request.run_limits = Some(AIAgentRunLimits {
                    max_llm_calls: Some(1),
                    ..AIAgentRunLimits::default()
                });
            });
            assert_eq!(
                allowed_one.next_call(&used(0), None, false, 0),
                NextCall::Answer(Some(AIRunStopReason::ModelCalls))
            );
        }
    }

    #[test]
    fn the_lower_limit_holds_and_only_the_projects_own_is_linked() {
        let reason = AIRunStopReason::TimeLimit;
        let project = |request: &mut AgenticStepRunRequest| {
            request.run_limits = Some(AIAgentRunLimits {
                max_llm_calls: Some(4),
                max_tokens: Some(1_000),
                max_wall_clock_ms: 900_000,
                ..AIAgentRunLimits::default()
            });
        };
        let run = bounds(RunEnd::WithAnswer, project);
        assert!(run.is_the_projects(reason) && run.is_the_projects(AIRunStopReason::ModelCalls));
        assert_eq!(
            run.next_call(&used(1), None, false, 15 * MINUTE_MS),
            NextCall::Answer(Some(reason))
        );
        // The last call the project allows is the answer; one past its tokens is not made.
        assert_eq!(run.next_call(&used(2), None, false, 0), NextCall::WithTools);
        assert_eq!(
            run.next_call(&used(3), None, false, 0),
            NextCall::Answer(Some(AIRunStopReason::ModelCalls))
        );
        assert_eq!(
            run.next_call(&used(4), None, true, 0),
            NextCall::Over(AIRunStopReason::ModelCalls)
        );
        let spent = AIAgentRunUsage {
            token_count: 1_000,
            ..used(1)
        };
        assert_eq!(
            run.next_call(&spent, None, false, 0),
            NextCall::Over(AIRunStopReason::Tokens)
        );

        let own = bounds(RunEnd::WithAnswer, |request| {
            project(request);
            request.max_wall_clock_ms = Some(60_000);
            request.max_steps = Some(2);
        });
        assert!(!own.is_the_projects(reason) && !own.is_the_projects(AIRunStopReason::ModelCalls));
        assert_eq!(
            own.next_call(&used(0), None, false, MINUTE_MS),
            NextCall::Answer(Some(reason))
        );
    }
}

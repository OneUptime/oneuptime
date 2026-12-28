//! What the tools of one run of OneUptime AI share, be they the toolbox's, a fix's own or those of
//! the project's MCP servers (Node's `ToolOutputPager`, `KubectlWaitBudget`, and the breakers of
//! `KubectlInvestigationToolkit` and `InfrastructureInvestigationToolkit`):
//!
//! - the long outputs its model was shown the first page of, to read on in;
//! - the clusters and resources whose agent left a command unanswered. One that is down would
//!   leave the next one unanswered too, so the run sends it no more;
//! - when its time is up. A command cannot be interrupted, so each is given only the time that is
//!   left, and one that no longer fits is not sent.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};

use parking_lot::Mutex;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::governance::{ToolOutputPager, READ_TOOL_OUTPUT_TOOL_NAME};
use crate::read_widgets::shown::figure;
use crate::setup_actions::words::Sentence;
use crate::tool_frame::answers_in_pages;

/// How long an agent has to take a command (`KUBECTL_CLAIM_TIMEOUT_MS`).
pub(crate) const CLAIM_WINDOW_MS: i64 = 60_000;
/// The shortest it is ever given: two of an agent's looks for work, so that one that is up is not
/// taken for one that is down (`MIN_KUBECTL_CLAIM_TIMEOUT_MS`).
const MIN_CLAIM_WINDOW_MS: i64 = 10_000;
/// The shortest a command is given to run (`MIN_KUBECTL_TIMEOUT_MS`).
pub(crate) const MIN_TIMEOUT_MS: i64 = 1_000;
/// What waiting for a command costs beside the two (`KUBECTL_WAIT_OVERHEAD_MS`).
const WAIT_OVERHEAD_MS: i64 = 6_000;
/// The least time a command is sent with.
pub(crate) const MIN_COMMAND_TIME_MS: i64 = MIN_CLAIM_WINDOW_MS + MIN_TIMEOUT_MS + WAIT_OVERHEAD_MS;

/// How long one command is waited for (`KubectlWaitPlan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CommandTime {
    /// How long its agent has to take it.
    pub(crate) claim_window_ms: i64,
    /// How long it may run.
    pub(crate) timeout_ms: i64,
}

impl CommandTime {
    /// The time of a command that runs for `timeout_ms` at most, with all the time an agent has
    /// to take one.
    pub(crate) const fn whole(timeout_ms: i64) -> Self {
        Self {
            claim_window_ms: CLAIM_WINDOW_MS,
            timeout_ms,
        }
    }

    /// The longest it can take until the command is answered for or given up on.
    pub(crate) const fn longest_ms(self) -> i64 {
        self.claim_window_ms + self.timeout_ms + WAIT_OVERHEAD_MS
    }

    /// The time of a command that asks for `timeout_ms`, with `remaining_ms` left of the run; or
    /// none, when too little is left for any. Running comes first, then its agent's time to take
    /// it: only one that is down needs all of that.
    fn within(remaining_ms: i64, timeout_ms: i64) -> Option<Self> {
        if remaining_ms < MIN_COMMAND_TIME_MS {
            return None;
        }
        let available = remaining_ms - WAIT_OVERHEAD_MS;
        let timeout_ms = timeout_ms
            .max(MIN_TIMEOUT_MS)
            .min(available - MIN_CLAIM_WINDOW_MS);
        Some(Self {
            claim_window_ms: CLAIM_WINDOW_MS.min(available - timeout_ms),
            timeout_ms,
        })
    }
}

/// What the tools of one run share.
#[derive(Debug)]
pub struct RunShared {
    outputs: ToolOutputPager,
    /// How long each cluster's or resource's agent was waited for in vain, in milliseconds.
    unanswered: Mutex<HashMap<Uuid, i64>>,
    /// When the run's time is up, in epoch milliseconds.
    deadline_at_ms: AtomicI64,
}

impl Default for RunShared {
    /// Nothing yet, and no time limit.
    fn default() -> Self {
        Self {
            outputs: ToolOutputPager::default(),
            unanswered: Mutex::default(),
            deadline_at_ms: AtomicI64::new(i64::MAX),
        }
    }
}

impl RunShared {
    /// The long outputs of the run.
    pub(crate) fn outputs(&self) -> &ToolOutputPager {
        &self.outputs
    }

    /// What `read_tool_output` answers to `arguments`: a page further on in one of the long
    /// outputs, or that there is no such output (`ToolOutputPager.buildReadTool`).
    pub(crate) fn read_output(&self, arguments: &Map<String, Value>) -> ToolExecutionOutcome {
        match self.outputs.read_page(arguments) {
            Ok((page, text)) => {
                let characters = vec![
                    ("label", page.label.as_value()),
                    ("start", figure(page.offset)),
                    ("end", figure(page.end)),
                ];
                let label = Sentence::of("{{label}} (characters {{start}}–{{end}})", characters);
                ToolExecutionOutcome {
                    success: true,
                    text,
                    row_count: Some(1),
                    error_message: None,
                    details: Some(ReadDetails::of(label, None)),
                }
            }
            Err(said) => ToolExecutionOutcome {
                success: false,
                text: said.clone(),
                row_count: None,
                error_message: Some(said),
                details: None,
            },
        }
    }

    /// The run's time is up at `deadline_at_ms`: said by its loop, again when it goes on after an
    /// approval.
    pub(crate) fn ends_at(&self, deadline_at_ms: i64) {
        self.deadline_at_ms.store(deadline_at_ms, Ordering::Relaxed);
    }

    /// How long is left of the run at `now_ms`, in milliseconds.
    pub(crate) fn remaining_ms(&self, now_ms: i64) -> i64 {
        self.deadline_at_ms
            .load(Ordering::Relaxed)
            .saturating_sub(now_ms)
    }

    /// The time of a command that asks for `timeout_ms` to run, sent at `now_ms`; or how much is
    /// left, when that is too little for any.
    pub(crate) fn command_time(&self, timeout_ms: i64, now_ms: i64) -> Result<CommandTime, i64> {
        let remaining = self.remaining_ms(now_ms);
        CommandTime::within(remaining, timeout_ms).ok_or(remaining)
    }

    /// The agent of the cluster or resource `place` left a command unanswered for `waited_ms`.
    pub(crate) fn left_unanswered(&self, place: Uuid, waited_ms: i64) {
        self.unanswered.lock().insert(place, waited_ms);
    }

    /// How long the agent of `place` was waited for in vain, when it left a command unanswered.
    pub(crate) fn waited_in_vain_ms(&self, place: Uuid) -> Option<i64> {
        self.unanswered.lock().get(&place).copied()
    }
}

/// What a conversation is told of the long outputs of its commands (`ChatInfrastructureAccess`,
/// `InvestigationThread.buildThreadInstructions`).
pub(crate) const READ_ON_IN_OUTPUTS: &str = "- When a command's output is long you see its first page; read the rest with read_tool_output whenever the part you need is further down. Never say something was not in an output you did not fully read.";

/// Offers what reads on in a long output, once, beside tools whose outputs can be long.
pub(crate) fn offer_reader(offered_tools: &mut Vec<String>) {
    let is_reader = |name: &String| name == READ_TOOL_OUTPUT_TOOL_NAME;
    if !offered_tools.iter().any(is_reader)
        && offered_tools.iter().any(|name| answers_in_pages(name))
    {
        offered_tools.push(READ_TOOL_OUTPUT_TOOL_NAME.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000_000;

    #[test]
    fn reading_on_is_offered_once_beside_what_answers_in_pages() {
        let offered = |names: &[&str]| {
            let mut names: Vec<String> = names.iter().map(ToString::to_string).collect();
            offer_reader(&mut names);
            names
        };
        assert_eq!(offered(&["query_monitors"]), ["query_monitors"]);
        assert_eq!(
            offered(&["run_kubectl", "call_mcp_tool"]),
            ["run_kubectl", "call_mcp_tool", "read_tool_output"]
        );
        assert_eq!(
            offered(&["read_tool_output", "run_kubectl"]),
            ["read_tool_output", "run_kubectl"]
        );
    }

    /// `KubectlWaitBudget.test.ts`.
    #[test]
    fn a_command_is_given_the_time_it_asks_for_while_there_is_room() {
        let run = RunShared::default();
        let whole = CommandTime::whole(30_000);
        // A run without a time limit, and one with time to spare.
        assert_eq!(run.command_time(30_000, NOW), Ok(whole));
        run.ends_at(NOW + 150_000);
        assert_eq!(run.command_time(30_000, NOW), Ok(whole));
        // To the millisecond.
        let just_fits = whole.longest_ms();
        assert_eq!(CommandTime::within(just_fits, 30_000), Some(whole));
        assert_eq!(
            CommandTime::within(just_fits - 1, 30_000),
            Some(CommandTime {
                claim_window_ms: CLAIM_WINDOW_MS - 1,
                timeout_ms: 30_000,
            })
        );
        // Never less than a second.
        assert_eq!(
            run.command_time(0, NOW).map(|time| time.timeout_ms),
            Ok(MIN_TIMEOUT_MS)
        );
    }

    #[test]
    fn near_the_end_the_agents_time_gives_way_first() {
        let within = |remaining, asked| {
            CommandTime::within(remaining, asked)
                .map(|time| (time.claim_window_ms, time.timeout_ms))
        };
        assert_eq!(within(80_000, 30_000), Some((44_000, 30_000)));
        assert_eq!(within(40_000, 120_000), Some((10_000, 24_000)));
        assert_eq!(within(MIN_COMMAND_TIME_MS, 120_000), Some((10_000, 1_000)));
        assert_eq!(within(MIN_COMMAND_TIME_MS - 1, 1_000), None);

        let run = RunShared::default();
        run.ends_at(NOW + 16_999);
        assert_eq!(run.command_time(1_000, NOW), Err(16_999));
        assert_eq!(run.command_time(1_000, NOW + 20_000), Err(-3_001));
        // An answer that goes on after an approval has its time again.
        run.ends_at(NOW + 200_000);
        assert!(run.command_time(1_000, NOW + 20_000).is_ok());
    }

    #[test]
    fn a_command_that_is_sent_ends_before_its_run() {
        for remaining in [
            -10_000, 0, 5_000, 16_999, 17_000, 17_001, 20_000, 30_000, 45_000, 60_000, 75_000,
            96_000, 100_000, 125_000, 150_000, 186_000, 200_000, 600_000,
        ] {
            for asked in [
                1_000, 5_000, 29_999, 30_000, 60_000, 90_000, 119_999, 120_000,
            ] {
                let Some(time) = CommandTime::within(remaining, asked) else {
                    assert!(remaining < MIN_COMMAND_TIME_MS, "{remaining} {asked}");
                    continue;
                };
                assert!(
                    time.longest_ms() <= remaining,
                    "{remaining} {asked}: {time:?}"
                );
                assert!((MIN_TIMEOUT_MS..=asked).contains(&time.timeout_ms));
                assert!((MIN_CLAIM_WINDOW_MS..=CLAIM_WINDOW_MS).contains(&time.claim_window_ms));
            }
        }
    }

    #[test]
    fn an_agent_that_left_a_command_unanswered_is_known_by_its_place() {
        let run = RunShared::default();
        let (cluster, host) = (Uuid::from_u128(1), Uuid::from_u128(2));
        run.left_unanswered(cluster, 60_000);
        assert_eq!(run.waited_in_vain_ms(cluster), Some(60_000));
        assert_eq!(run.waited_in_vain_ms(host), None);
    }
}

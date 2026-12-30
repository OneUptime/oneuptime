//! Why no Runner may run a step, in the words its run fails with
//! (`packages/Common/Types/Runner/RunnerChoice.ts`).

use crate::governance::RunbookStepType;
use ou_config::js::{utf16_len, utf16_prefix};

/// How much is shown of the text a step names its Runner by, in UTF-16 units.
const MAX_SHOWN: usize = 80;

/// Why no Runner may run a step. A step that picks the Global Runner itself is told so, and is
/// not pointed at a default Runner it does not follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunnerChoiceRefusal<'a> {
    /// The step names its Runner by something that is no ID.
    InvalidRunnerId(&'a str),
    /// The Runner it picked is none of its project's.
    RunnerNotFound,
    /// It is to run on a global Runner, and those never run its type.
    NeedsOwnRunner { picks_global: bool },
    /// Its project does not use global Runners.
    GlobalRunnersOff { picks_global: bool },
    /// There is no global Runner.
    NoGlobalRunner { picks_global: bool },
}

impl RunnerChoiceRefusal<'_> {
    pub(crate) fn describe(self, step_type: RunbookStepType) -> String {
        let name = step_type.name();
        let why = match self {
            Self::InvalidRunnerId(given) => {
                let cut = if utf16_len(given) > MAX_SHOWN { "…" } else { "" };
                let shown = utf16_prefix(given, MAX_SHOWN);
                format!("names its Runner by \"{shown}{cut}\", which is not a Runner ID. Open the step and pick its Runner again.")
            }
            Self::RunnerNotFound => "picked a Runner that is not one of this project's Runners any more. It may have been deleted. Open the step and pick another Runner.".to_string(),
            Self::NeedsOwnRunner { picks_global: true } => format!("picks the Global Runner, but global Runners run JavaScript steps only: {name} steps run on a Runner of your own, inside your network. Pick one of your Runners for the step."),
            Self::NeedsOwnRunner { picks_global: false } => format!("has no Runner. {name} steps run on a Runner of your own, inside your network: global Runners run JavaScript steps only. Pick one of your Runners for the step, or make one the project's default Runner under Runbooks → Runners."),
            Self::GlobalRunnersOff { picks_global: true } => "picks the Global Runner, and this project does not use global Runners. Pick one of your Runners for the step, or turn global Runners on under Runbooks → Runners.".to_string(),
            Self::GlobalRunnersOff { picks_global: false } => "has no Runner of its own, and this project does not use global Runners. Pick one of your Runners for the step, make one the project's default Runner, or turn global Runners on under Runbooks → Runners.".to_string(),
            Self::NoGlobalRunner { picks_global: true } => "picks the Global Runner, and there is no global Runner to run it. Pick one of your Runners for the step.".to_string(),
            Self::NoGlobalRunner { picks_global: false } => "has no Runner of its own, and there is no global Runner to run it. Pick one of your Runners for the step, or make one the project's default Runner under Runbooks → Runners.".to_string(),
        };
        format!("This {name} step {why}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RunnerChoiceRefusal as Refusal;

    /// The sentences of Node's `describeRunnerChoiceRefusal`.
    #[test]
    fn a_step_no_runner_may_run_is_told_why_and_what_to_do() {
        let eighty = "x".repeat(80);
        let longer = format!("{eighty}yz");
        let named = |step: &str, shown: &str| {
            format!("This {step} step names its Runner by \"{shown}\", which is not a Runner ID. Open the step and pick its Runner again.")
        };
        let said = |refusal: Refusal<'_>, step_type| refusal.describe(step_type);
        assert_eq!(
            said(Refusal::InvalidRunnerId("web-1"), RunbookStepType::Bash),
            named("Bash", "web-1")
        );
        assert_eq!(
            said(
                Refusal::InvalidRunnerId(&eighty),
                RunbookStepType::Kubernetes
            ),
            named("Kubernetes", &eighty)
        );
        assert_eq!(
            said(Refusal::InvalidRunnerId(&longer), RunbookStepType::Ssh),
            named("SSH", &format!("{eighty}…"))
        );
        for (refusal, step_type, sentence) in [
            (
                Refusal::RunnerNotFound,
                RunbookStepType::JavaScript,
                "This JavaScript step picked a Runner that is not one of this project's Runners any more. It may have been deleted. Open the step and pick another Runner.",
            ),
            (
                Refusal::NeedsOwnRunner { picks_global: true },
                RunbookStepType::Bash,
                "This Bash step picks the Global Runner, but global Runners run JavaScript steps only: Bash steps run on a Runner of your own, inside your network. Pick one of your Runners for the step.",
            ),
            (
                Refusal::NeedsOwnRunner { picks_global: false },
                RunbookStepType::Ssh,
                "This SSH step has no Runner. SSH steps run on a Runner of your own, inside your network: global Runners run JavaScript steps only. Pick one of your Runners for the step, or make one the project's default Runner under Runbooks → Runners.",
            ),
            (
                Refusal::GlobalRunnersOff { picks_global: true },
                RunbookStepType::JavaScript,
                "This JavaScript step picks the Global Runner, and this project does not use global Runners. Pick one of your Runners for the step, or turn global Runners on under Runbooks → Runners.",
            ),
            (
                Refusal::GlobalRunnersOff { picks_global: false },
                RunbookStepType::JavaScript,
                "This JavaScript step has no Runner of its own, and this project does not use global Runners. Pick one of your Runners for the step, make one the project's default Runner, or turn global Runners on under Runbooks → Runners.",
            ),
            (
                Refusal::NoGlobalRunner { picks_global: true },
                RunbookStepType::JavaScript,
                "This JavaScript step picks the Global Runner, and there is no global Runner to run it. Pick one of your Runners for the step.",
            ),
            (
                Refusal::NoGlobalRunner { picks_global: false },
                RunbookStepType::JavaScript,
                "This JavaScript step has no Runner of its own, and there is no global Runner to run it. Pick one of your Runners for the step, or make one the project's default Runner under Runbooks → Runners.",
            ),
        ] {
            assert_eq!(said(refusal, step_type), sentence);
        }
    }
}

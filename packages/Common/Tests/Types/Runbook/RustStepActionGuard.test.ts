import { JSONObject } from "../../../Types/JSON";
import RunbookExecutionStatus from "../../../Types/Runbook/RunbookExecutionStatus";
import { RunbookStep } from "../../../Types/Runbook/RunbookStep";
import {
  RunbookStepAction,
  RunbookStepActionDecision,
  decideRunbookStepAction,
} from "../../../Types/Runbook/RunbookStepAction";
import { RunbookStepExecutionState } from "../../../Types/Runbook/RunbookStepExecution";
import RunbookStepExecutionStatus from "../../../Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST SERVER COMPLETES AND SKIPS A RUN'S STEPS BY THE RULES THE RUN'S
 * PAGE OFFERS THEM BY, AND REFUSES IN THE SAME WORDS.
 *
 * ou-runbook has its own copy of decideRunbookStepAction
 * (src/engine/step_action.rs). Its test holds the copy to what the
 * TypeScript answers for every state of a run and of a step, kept in
 * rust/crates/ou-runbook/tests/fixtures/node_step_actions.json. This holds
 * the file to what the TypeScript answers now: a rule judged or worded anew
 * fails this until the file is written again with what this prints - and
 * then the Rust test fails until the Rust copy says the same.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(__dirname, "../../../../..");
const RUST_FIXTURE_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "rust/crates/ou-runbook/tests/fixtures/node_step_actions.json",
);

const makeStep: (id: string, step: Partial<RunbookStep>) => RunbookStep = (
  id: string,
  step: Partial<RunbookStep>,
): RunbookStep => {
  return {
    id,
    order: 0,
    type: RunbookStepType.Bash,
    title: "Fail over",
    config: {},
    ...step,
  } as RunbookStep;
};

// What stands before the step that is acted on: the second waits for a person.
const BEFORE: Array<RunbookStepExecutionState> = [
  {
    step: makeStep("look", { title: "Look at the replica" }),
    status: RunbookStepExecutionStatus.Completed,
  },
  {
    step: makeStep("confirm", {
      type: RunbookStepType.Manual,
      title: "Confirm the impact",
    }),
    status: RunbookStepExecutionStatus.WaitingForUser,
  },
];

const STEPS: { [kind: string]: RunbookStep } = {
  manual: makeStep("target", { type: RunbookStepType.Manual }),
  "approved before it runs": makeStep("target", {
    requireApprovalBeforeRunning: true,
  }),
  "approved after it ran": makeStep("target", { requireApproval: true }),
  automated: makeStep("target", {}),
};

// Whether the run goes on, or why the step is left as it is.
const answerOf: (
  action: RunbookStepAction,
  executionStatus: RunbookExecutionStatus,
  target: RunbookStepExecutionState,
) => boolean | string = (
  action: RunbookStepAction,
  executionStatus: RunbookExecutionStatus,
  target: RunbookStepExecutionState,
): boolean | string => {
  const decision: RunbookStepActionDecision = decideRunbookStepAction({
    action,
    executionStatus,
    stepExecutions: [...BEFORE, target],
    stepId: target.step.id,
  });

  return decision.allowed ? decision.resumesExecution : decision.reason;
};

// What the fixture holds, as the TypeScript answers it now.
const getNodeAnswers: () => JSONObject = (): JSONObject => {
  const answers: JSONObject = {};

  for (const executionStatus of Object.values(RunbookExecutionStatus)) {
    const ofRun: JSONObject = {};

    for (const [kind, step] of Object.entries(STEPS)) {
      const ofStep: JSONObject = {};

      for (const status of Object.values(RunbookStepExecutionStatus)) {
        const target: RunbookStepExecutionState = { step, status };

        ofStep[status] = {
          complete: answerOf(
            RunbookStepAction.Complete,
            executionStatus,
            target,
          ),
          skip: answerOf(RunbookStepAction.Skip, executionStatus, target),
        };
      }

      ofRun[kind] = ofStep;
    }

    answers[executionStatus] = ofRun;
  }

  return JSON.parse(
    JSON.stringify({ before: BEFORE, steps: STEPS, answers }),
  ) as JSONObject;
};

describe("RustStepActionGuard", () => {
  test("the Rust server allows what the TypeScript allows a person to do to a step now, and refuses the rest in its words", () => {
    const fixture: JSONObject = JSON.parse(
      fs.readFileSync(RUST_FIXTURE_FILE, "utf8"),
    ) as JSONObject;

    // On a difference, write this to the fixture: JSON.stringify(answers, null, 1).
    expect(fixture).toEqual(getNodeAnswers());
  });
});

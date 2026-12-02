import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import {
  SecurityPlaybookActionDefinition,
  SecurityPlaybookActionType,
  getSecurityPlaybookAction,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookAction";
import { SecurityPlaybookStepStatus } from "Common/Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import {
  SecurityPlaybookStep,
  doesStepNeedApproval,
  parseSecurityPlaybookSteps,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookStep";
import {
  SecurityPlaybookStepRunIf,
  evaluateSecurityPlaybookStepCondition,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookStepCondition";
import {
  SecurityPlaybookStepResult,
  SecurityPlaybookTarget,
  SecurityPlaybookTargetState,
  readStepResults,
  readStepTargets,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookStepResult";
import ObjectID from "Common/Types/ObjectID";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import { NumberedStep, describeRunIf } from "./SecurityPlaybookStepForm";

// The one-click undo's button on a contained target, by the action it runs.
export const UNDO_BUTTON_TITLES: Partial<
  Record<SecurityPlaybookActionType, string>
> = {
  [SecurityPlaybookActionType.UnsuspendOktaUser]: translationKey("Unsuspend"),
  [SecurityPlaybookActionType.LiftCrowdStrikeContainment]:
    translationKey("Lift Containment"),
  [SecurityPlaybookActionType.ReleaseDefenderDevice]: translationKey("Release"),
  [SecurityPlaybookActionType.UnquarantineNeuVectorWorkload]:
    translationKey("Release"),
  [SecurityPlaybookActionType.EnableEntraIdUser]: translationKey("Enable"),
  [SecurityPlaybookActionType.UnsuspendGoogleWorkspaceUser]:
    translationKey("Unsuspend"),
  // A block an address step made, lifted from its run (#10342).
  [SecurityPlaybookActionType.LiftAddressBlock]: translationKey("Lift"),
};

export interface RunStepRow {
  index: number;
  // The step's id in the run, which its undo names.
  stepId: string;
  action: string;
  title: string;
  icon: IconProp;
  result: SecurityPlaybookStepResult | undefined;
  requiresApproval: boolean;
  // The earlier steps' results it ran only after (Run This Step), if any.
  runIf?: SecurityPlaybookStepRunIf | undefined;
}

const STEP_STATUSES: Array<string> = Object.values(SecurityPlaybookStepStatus);

function readText(value: JSONValue | undefined): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

// The results as stored, for a run whose step snapshot no longer reads.
function readStoredResults(
  value: JSONArray | undefined,
): Array<SecurityPlaybookStepResult> {
  if (!Array.isArray(value)) {
    return [];
  }

  const results: Array<SecurityPlaybookStepResult> = [];

  for (const item of value) {
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      continue;
    }

    const record: JSONObject = item as JSONObject;
    const status: string = String(record["status"] || "");

    results.push({
      stepId: String(record["stepId"] || ""),
      action: String(record["action"] || "") as SecurityPlaybookActionType,
      status: STEP_STATUSES.includes(status)
        ? (status as SecurityPlaybookStepStatus)
        : SecurityPlaybookStepStatus.Pending,
      message: readText(record["message"]),
      error: readText(record["error"]),
      targets: readStepTargets(record["targets"]),
    });
  }

  return results;
}

/*
 * A run's steps beside what became of each. The steps are the run's own
 * snapshot, so a playbook edited after the run started still shows what
 * this run did. A snapshot that no longer reads (written by an older
 * version) falls back to the results alone.
 */
export function getRunStepRows(data: {
  steps: JSONArray | undefined;
  stepResults: JSONArray | undefined;
}): Array<RunStepRow> {
  let steps: Array<SecurityPlaybookStep> = [];

  try {
    steps = parseSecurityPlaybookSteps(data.steps || []);
  } catch {
    steps = [];
  }

  const results: Array<SecurityPlaybookStepResult> =
    steps.length > 0
      ? readStepResults(data.stepResults || [], steps)
      : readStoredResults(data.stepResults);

  const count: number = Math.max(steps.length, results.length);
  const rows: Array<RunStepRow> = [];

  for (let index: number = 0; index < count; index++) {
    const step: SecurityPlaybookStep | undefined = steps[index];
    const result: SecurityPlaybookStepResult | undefined = results[index];
    const action: string = step?.action || result?.action || "";
    const definition: SecurityPlaybookActionDefinition | undefined =
      getSecurityPlaybookAction(action);

    rows.push({
      index,
      stepId: step?.id || result?.stepId || "",
      action,
      title: definition?.title || action,
      icon: definition?.icon || IconProp.Circle,
      result,
      requiresApproval: step ? doesStepNeedApproval(step) : false,
      ...(step?.runIf ? { runIf: step.runIf } : {}),
    });
  }

  return rows;
}

/*
 * Why a run skipped a step that waits on an earlier step's result (Run
 * This Step), in the words of the step's card in the editor: "Only if step
 * 1 found a known-bad entity", in the reader's language - where the run's
 * own message is the server's English, and opens with the Skipped its pill
 * already says. Worked out the way the engine decided it, from the results
 * before the step. Undefined for a step that ran, and for one skipped for a
 * reason of its own (nothing to act on), whose message says why.
 */
export function getSkippedRunIf(data: {
  rows: ReadonlyArray<RunStepRow>;
  row: RunStepRow;
  translator: Translator;
}): string | undefined {
  const { row } = data;

  if (row.result?.status !== SecurityPlaybookStepStatus.Skipped || !row.runIf) {
    return undefined;
  }

  // Skipped because a Stop step ended the run first, not for its condition.
  if (getRunStoppedBefore(data)) {
    return undefined;
  }

  const steps: Array<NumberedStep> = data.rows.map(
    (candidate: RunStepRow): NumberedStep => {
      return { id: candidate.stepId, action: candidate.action };
    },
  );
  const condition: { holds: boolean } = evaluateSecurityPlaybookStepCondition({
    condition: row.runIf,
    index: row.index,
    steps: data.rows.map(
      (
        candidate: RunStepRow,
      ): { id: string; action: SecurityPlaybookActionType } => {
        return {
          id: candidate.stepId,
          action: candidate.action as SecurityPlaybookActionType,
        };
      },
    ),
    results: data.rows.map(
      (
        candidate: RunStepRow,
      ): {
        status: SecurityPlaybookStepStatus | undefined;
        found?: boolean | undefined;
      } => {
        return {
          status: candidate.result?.status,
          found: candidate.result?.found,
        };
      },
    ),
  });

  if (condition.holds) {
    return undefined;
  }

  return (
    describeRunIf({
      step: { runIf: row.runIf, onlyIfThreatIntelMatched: false },
      steps,
      translator: data.translator,
    }) || undefined
  );
}

// A Stop step that ran: the run ended there, as done.
function isRunEndingStop(row: RunStepRow): boolean {
  return (
    row.action === SecurityPlaybookActionType.StopRun &&
    row.result?.status === SecurityPlaybookStepStatus.Succeeded
  );
}

/*
 * The Stop step that ended the run before a step the run skipped for it:
 * its row, so the card says where, in the reader's language - where the
 * run's own message is the server's English. Undefined for a step that
 * ran, and for one skipped for a reason of its own.
 */
export function getRunStoppedBefore(data: {
  rows: ReadonlyArray<RunStepRow>;
  row: RunStepRow;
}): RunStepRow | undefined {
  if (data.row.result?.status !== SecurityPlaybookStepStatus.Skipped) {
    return undefined;
  }

  return data.rows.find((candidate: RunStepRow): boolean => {
    return candidate.index < data.row.index && isRunEndingStop(candidate);
  });
}

/*
 * The targets the step a run waits on asks the approver about, the way the
 * approval shows them: the ones to tick or untick, and the protected ones
 * it never acts on.
 */
export function getApprovalTargets(run: {
  steps?: JSONArray | undefined;
  stepResults?: JSONArray | undefined;
  currentStepIndex?: number | undefined;
}): {
  proposed: Array<SecurityPlaybookTarget>;
  protectedTargets: Array<SecurityPlaybookTarget>;
} {
  const row: RunStepRow | undefined = getRunStepRows({
    steps: run.steps,
    stepResults: run.stepResults,
  })[run.currentStepIndex || 0];
  const targets: Array<SecurityPlaybookTarget> = row?.result?.targets || [];

  return {
    proposed: targets.filter((target: SecurityPlaybookTarget): boolean => {
      return target.state === SecurityPlaybookTargetState.Proposed;
    }),
    protectedTargets: targets.filter(
      (target: SecurityPlaybookTarget): boolean => {
        return target.state === SecurityPlaybookTargetState.Protected;
      },
    ),
  };
}

/*
 * A run in one line, for a list of runs that shows each run's steps only on
 * request: how far it got, the step it stopped at when one failed or was
 * turned down, and the Stop step that ended it, as done, when one did.
 */
export interface RunStepsSummary {
  total: number;
  // Steps that are done: succeeded, or skipped because their condition did not hold.
  done: number;
  // The first step that failed or was rejected, which ended the run.
  stoppedAt: RunStepRow | undefined;
  // The Stop step that ended the run, as done.
  endedAt: RunStepRow | undefined;
}

const DONE_STEP_STATUSES: ReadonlyArray<string> = [
  SecurityPlaybookStepStatus.Succeeded,
  SecurityPlaybookStepStatus.Skipped,
];

const STOPPING_STEP_STATUSES: ReadonlyArray<string> = [
  SecurityPlaybookStepStatus.Failed,
  SecurityPlaybookStepStatus.Rejected,
];

export function summarizeRunSteps(
  rows: ReadonlyArray<RunStepRow>,
): RunStepsSummary {
  return {
    total: rows.length,
    done: rows.filter((row: RunStepRow): boolean => {
      return DONE_STEP_STATUSES.includes(row.result?.status || "");
    }).length,
    stoppedAt: rows.find((row: RunStepRow): boolean => {
      return STOPPING_STEP_STATUSES.includes(row.result?.status || "");
    }),
    endedAt: rows.find(isRunEndingStop),
  };
}

// Whether this person started the run: they cannot approve its steps.
export function didStartRun(
  triggeredByUserId: ObjectID | undefined | null,
  userId: ObjectID | undefined | null,
): boolean {
  return Boolean(
    triggeredByUserId &&
      userId &&
      triggeredByUserId.toString() === userId.toString(),
  );
}

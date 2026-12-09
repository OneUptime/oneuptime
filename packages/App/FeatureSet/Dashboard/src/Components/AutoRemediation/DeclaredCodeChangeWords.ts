import {
  AiRemediationCommand,
  AiRemediationCommandExecutionStatus,
  AiRemediationCommandPlan,
  AiRemediationRollbackStatus,
} from "Common/Types/AutoRemediation/AiRemediationCommandPlan";
import AutoRemediationSuggestionStatus from "Common/Types/AutoRemediation/AutoRemediationSuggestionStatus";
import { isCloudAiResourceType } from "Common/Types/ResourceAiAgent/AiResourceType";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import {
  DeclaredCodeChangeJSON,
  DeclaredCodeChangeState,
  DeclaredCodeOwnerCandidateJSON,
  DeclaredCodeOwnerReason,
  DeclaredCodePrivateRecord,
  getLastingCloudChange,
  isLastingGitOpsKubectlCommand,
  readDeclaredCode,
} from "Common/Utils/AiRemediation/DeclaredCodeChange";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { CODE_TASK_HIDDEN_SENTENCE } from "../Code/CodeTaskHiddenCopy";
// A type alone: the step marks' tones, whose colours the line's mark takes.
import type { RemediationFixStepTone } from "./RemediationFixSteps";

/*
 * A FIX THAT LASTS, ON THE FIX'S CARD: THE WORDS AND THE CHOICES.
 *
 * A step that changes a value of a cloud resource declared as code (its
 * command carries managedAsCode, and the change is one whose value the code
 * declares) can also become a pull request to that code
 * (Utils/AiRemediation/DeclaredCodeChange): a line under the step offers it,
 * a dialog asks before opening it - which repository, and why that one -
 * and the line then says where the pull request stands. A step whose fix
 * was rolled back offers none (isFixRolledBack).
 *
 * Import-clean on purpose: the suites read it without a browser.
 */

// Whether a step of a fix can be asked for in the code that declares its resource.
export function canAskForDeclaredCodeChange(
  command: AiRemediationCommand,
): boolean {
  if (isLastingGitOpsKubectlCommand(command)) {
    return true;
  }

  return Boolean(
    command.stepType === RunbookStepType.ResourceCommand &&
      isCloudAiResourceType(command.resourceType) &&
      readDeclaredCode(command.managedAsCode) &&
      getLastingCloudChange({
        resourceType: command.resourceType,
        command: command.command,
      }),
  );
}

/*
 * Whether a fix was rolled back, as its rollback step says it
 * (RemediationFixSteps): it did not work, and OneUptime undid what it ran,
 * is undoing it, or could not undo all of it - a rollback that failed asks
 * for the change to be undone by hand. A fix nothing of which was undone
 * was not (Not rolled back): its owner had put back what it changed, or
 * none of its commands has an undo.
 *
 * Its change is not one to keep, so none of its steps offers a pull request
 * to the code (#13481): the next round of OneUptime AI on the same page says
 * repeating the change is not safe.
 */
export function isFixRolledBack(
  plan: Pick<
    AiRemediationCommandPlan,
    "commands" | "rollbackStatus" | "rollbackHeartbeatAt"
  >,
): boolean {
  if (
    plan.rollbackStatus === AiRemediationRollbackStatus.Completed ||
    plan.rollbackStatus === AiRemediationRollbackStatus.Failed
  ) {
    return true;
  }

  if (plan.rollbackStatus === AiRemediationRollbackStatus.NotApplicable) {
    return false;
  }

  // Not settled yet: under way once an undo started, or the rollback arm beat.
  return (
    Boolean(plan.rollbackHeartbeatAt) ||
    plan.commands.some((command: AiRemediationCommand): boolean => {
      return Boolean(command.rollbackExecution);
    })
  );
}

// Whether the live change of a step ran, so the code is to say what the resource does now.
export function hasLiveChangeRun(command: AiRemediationCommand): boolean {
  return (
    command.execution?.status === AiRemediationCommandExecutionStatus.Succeeded
  );
}

// The step's code change, from the list the card read.
export function findDeclaredCodeChange(
  changes: ReadonlyArray<DeclaredCodeChangeJSON>,
  sequence: number,
): DeclaredCodeChangeJSON | null {
  return (
    changes.find((change: DeclaredCodeChangeJSON): boolean => {
      return change.sequence === sequence;
    }) || null
  );
}

// The answer of the list route, as the card reads it.
export function readDeclaredCodeChanges(
  value: unknown,
): Array<DeclaredCodeChangeJSON> {
  const list: unknown =
    value && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)["changes"]
      : null;

  if (!Array.isArray(list)) {
    return [];
  }

  const states: Array<string> = Object.values(DeclaredCodeChangeState);
  const changes: Array<DeclaredCodeChangeJSON> = [];

  for (const raw of list) {
    const row: Record<string, unknown> | null =
      raw && typeof raw === "object" && !Array.isArray(raw)
        ? (raw as Record<string, unknown>)
        : null;

    if (
      !row ||
      typeof row["sequence"] !== "number" ||
      typeof row["taskId"] !== "string" ||
      !states.includes(row["state"] as string)
    ) {
      continue;
    }

    // A task hidden from the reader: no task, repository or pull request.
    if (row["state"] === DeclaredCodeChangeState.Hidden) {
      changes.push({
        sequence: row["sequence"],
        taskId: "",
        repositoryName: "",
        state: DeclaredCodeChangeState.Hidden,
      });
      continue;
    }

    const change: DeclaredCodeChangeJSON = {
      sequence: row["sequence"],
      taskId: row["taskId"],
      repositoryName:
        typeof row["repositoryName"] === "string" ? row["repositoryName"] : "",
      state: row["state"] as DeclaredCodeChangeState,
    };

    if (
      typeof row["pullRequestUrl"] === "string" &&
      (row["pullRequestUrl"].startsWith("https://") ||
        row["pullRequestUrl"].startsWith("http://"))
    ) {
      change.pullRequestUrl = row["pullRequestUrl"];
    }

    if (typeof row["pullRequestNumber"] === "number") {
      change.pullRequestNumber = row["pullRequestNumber"];
    }

    changes.push(change);
  }

  return changes;
}

// How often the card asks again while a pull request is being written.
export const DECLARED_CODE_CHANGE_POLL_MS: number = 15000;

// ---- The step's notes ------------------------------------------------------------

/*
 * Above a declared resource's step, which change the code declares: one
 * that sets a value - the next apply would put it back, so the code is to
 * change too - or one that sets nothing the code declares (a restart, a
 * reboot, a start or a fail over), which the next apply leaves alone.
 */
export const DECLARED_CODE_LASTING_NOTE: string = translationKey(
  "Declared as code by {{owner}}: the next apply may put the old value back, so change the code too.",
);
export const DECLARED_CODE_NOT_LASTING_NOTE: string = translationKey(
  "Declared as code by {{owner}}: this change sets nothing the code declares, so the next apply does not undo it.",
);

// ---- The line under the step ---------------------------------------------------

export const DECLARED_CODE_ASK_TITLE: string = translationKey(
  "Open a pull request to the code",
);
// Beside the button where no note above says why (the run step's list).
export const DECLARED_CODE_ASK_HINT: string = translationKey(
  "The same change in the {{code}} code, so the next apply keeps it.",
);

/*
 * The links under the line, in the words of the fix in the code beside it
 * on the same card (RemediationCodeFix): View progress while it is written,
 * Answer in Code while it waits, View task and View pull request after.
 */
export const DECLARED_CODE_VIEW_PROGRESS: string =
  translationKey("View progress");
export const DECLARED_CODE_VIEW_TASK: string = translationKey("View task");
export const DECLARED_CODE_ANSWER: string = translationKey("Answer in Code");
export const DECLARED_CODE_VIEW_PULL_REQUEST: string =
  translationKey("View pull request");
/*
 * With its number, one sentence: the number ("#482") where the reader's
 * language puts it. It was "View pull request" and the number after it, in
 * English's order (#8483).
 */
export const DECLARED_CODE_VIEW_PULL_REQUEST_NUMBER: string = translationKey(
  "View pull request {{number}}",
);
export const DECLARED_CODE_TRY_AGAIN: string = translationKey("Try again");

// What the line says of a pull request asked for, by where it stands.
export const DECLARED_CODE_STATE_WORDS: Readonly<
  Record<DeclaredCodeChangeState, string>
> = {
  [DeclaredCodeChangeState.Writing]: translationKey(
    "A pull request to the code is being written in {{repository}}.",
  ),
  [DeclaredCodeChangeState.Opened]: translationKey(
    "A pull request to the code is open in {{repository}}: merge it, and the next apply keeps the fix.",
  ),
  [DeclaredCodeChangeState.WaitingForYou]: translationKey(
    "The pull request to the code in {{repository}} waits for your answer.",
  ),
  [DeclaredCodeChangeState.Ended]: translationKey(
    "OneUptime AI read the code in {{repository}} and found nothing to change.",
  ),
  [DeclaredCodeChangeState.Failed]: translationKey(
    "The pull request to the code could not be written in {{repository}}.",
  ),
  /*
   * Its task carries a private incident or alert the reader may not open:
   * no repository, nothing of how it stands.
   */
  [DeclaredCodeChangeState.Hidden]: CODE_TASK_HIDDEN_SENTENCE,
};

/*
 * An open pull request under a step whose fix was rolled back
 * (isFixRolledBack), asked for before it was: said, never with "merge it,
 * and the next apply keeps the fix" - the fix did not work.
 */
export const DECLARED_CODE_OPENED_ROLLED_BACK_WORDS: string = translationKey(
  "A pull request to the code is open in {{repository}}, but the fix was rolled back: merge it only if you still want the change.",
);

/*
 * Each state's mark, in the AI card's colours (RemediationFixStepList):
 * indigo while it moves, emerald once it is done, amber while it waits for
 * the reader, grey when it did nothing, red when it failed.
 */
export type DeclaredCodeChangeTone = RemediationFixStepTone;

export const DECLARED_CODE_STATE_TONES: Readonly<
  Record<DeclaredCodeChangeState, DeclaredCodeChangeTone>
> = {
  [DeclaredCodeChangeState.Writing]: "live",
  [DeclaredCodeChangeState.Opened]: "done",
  [DeclaredCodeChangeState.WaitingForYou]: "attention",
  [DeclaredCodeChangeState.Ended]: "idle",
  [DeclaredCodeChangeState.Failed]: "failed",
  [DeclaredCodeChangeState.Hidden]: "idle",
};

// A repository the reader may not read is still a repository.
export const DECLARED_CODE_UNNAMED_REPOSITORY: string =
  translationKey("a repository");

// ---- The dialog that asks before opening it ----------------------------------

export const DECLARED_CODE_DIALOG_TITLE: string = translationKey(
  "Open a pull request to the code",
);
export const DECLARED_CODE_DIALOG_DESCRIPTION: string = translationKey(
  "{{code}} declares this resource, so the next apply puts back whatever the code says. A pull request makes the code say the same as the fix.",
);
export const DECLARED_CODE_DIALOG_CHANGE_LABEL: string =
  translationKey("The change");
export const DECLARED_CODE_DIALOG_TARGET: string = translationKey(
  "Most likely the {{attribute}} of the {{resourceType}} that declares it.",
);
export const DECLARED_CODE_DIALOG_REPOSITORY_LABEL: string =
  translationKey("Repository");
export const DECLARED_CODE_DIALOG_SUBMIT: string =
  translationKey("Open pull request");
export const DECLARED_CODE_DIALOG_LOADING: string = translationKey(
  "Looking for the code in your repositories…",
);
export const DECLARED_CODE_DIALOG_TRY_AGAIN: string =
  translationKey("Try again");

/*
 * Whether reading the repositories again may answer otherwise: no answer at
 * all (-1 or 0), a server or gateway error, a timeout or too many requests
 * may pass; a refusal (a step that is not declared as code, a fix the
 * reader may not read) says the same every time, so it has no Try again -
 * the rule the Cloud AI agent's key uses (isCloudAiAgentKeyFailureRetryable).
 */
export function isDeclaredCodeReadRetryable(statusCode: number): boolean {
  if (statusCode === 408 || statusCode === 429) {
    return true;
  }

  return !(statusCode >= 400 && statusCode < 500);
}
export const DECLARED_CODE_DIALOG_NO_REPOSITORY: string = translationKey(
  "No repository connected to Code can take this pull request yet.",
);
export const DECLARED_CODE_DIALOG_CONNECT: string = translationKey(
  "Connect a repository",
);
export const DECLARED_CODE_DIALOG_MAY_NOT_ASK: string = translationKey(
  "You may not ask AI to work in it.",
);
/*
 * The search for a repository nothing pointed to (#11076): any connected
 * one the reader may ask AI to work in, searched on the server.
 */
export const DECLARED_CODE_DIALOG_ANOTHER_REPOSITORY: string =
  translationKey("Another repository");
export const DECLARED_CODE_DIALOG_PICK_REPOSITORY: string =
  translationKey("Pick a repository");
export const DECLARED_CODE_DIALOG_NO_ASKABLE_REPOSITORY: string =
  translationKey(
    "No connected repository you may ask OneUptime AI to work in.",
  );
/*
 * Who reads the pull request, said before it is opened (#9165): everyone
 * with access to the repository, whoever may read the fix - and, for a fix
 * of a private record, that the pull request leaves the record out.
 */
export const DECLARED_CODE_DIALOG_WHO_SEES: string = translationKey(
  "Everyone with access to the repository can see this pull request, with the change and its description.",
);
export const DECLARED_CODE_DIALOG_WHO_SEES_PRIVATE_INCIDENT: string =
  translationKey(
    "Everyone with access to the repository can see this pull request, with the change and its description. It leaves this private incident out.",
  );
export const DECLARED_CODE_DIALOG_WHO_SEES_PRIVATE_ALERT: string =
  translationKey(
    "Everyone with access to the repository can see this pull request, with the change and its description. It leaves this private alert out.",
  );

// The sentence for a fix of a private record of that kind, or of no private one.
export function getDeclaredCodeWhoSeesNote(
  privateRecord: DeclaredCodePrivateRecord | null | undefined,
): string {
  if (privateRecord === "incident") {
    return DECLARED_CODE_DIALOG_WHO_SEES_PRIVATE_INCIDENT;
  }

  if (privateRecord === "alert") {
    return DECLARED_CODE_DIALOG_WHO_SEES_PRIVATE_ALERT;
  }

  return DECLARED_CODE_DIALOG_WHO_SEES;
}

export const DECLARED_CODE_DIALOG_WAITING_NOTE: string = translationKey(
  "The live change still waits for approval: approve it too to fix the problem now, or dismiss it and let the next apply make the change once the pull request is merged.",
);
export const DECLARED_CODE_DIALOG_RAN_NOTE: string = translationKey(
  "The live change already ran: the pull request makes the code say the same, so the next apply does not undo it.",
);
export const DECLARED_CODE_DIALOG_DISMISSED_NOTE: string = translationKey(
  "The live change was dismissed: once the pull request is merged, the next apply makes the change.",
);
// Approved and on its way, or it did not finish: nothing to decide about it here.
export const DECLARED_CODE_DIALOG_APPROVED_NOTE: string = translationKey(
  "The pull request makes the code say what the fix sets, so the next apply keeps it.",
);

/*
 * What becomes of the live change, as the dialog says it under the
 * repositories: by how its step ran, else by where the fix stands - it
 * still waits for approval, it was dismissed (the pull request alone makes
 * the change), or it was approved. Without the fix's status (the run
 * step's list, whose fix was approved), by how the step ran alone.
 */
export function getDeclaredCodeLiveChangeNote(data: {
  command: AiRemediationCommand;
  suggestionStatus?: AutoRemediationSuggestionStatus | undefined;
}): string {
  if (hasLiveChangeRun(data.command)) {
    return DECLARED_CODE_DIALOG_RAN_NOTE;
  }

  if (data.suggestionStatus === AutoRemediationSuggestionStatus.Dismissed) {
    return DECLARED_CODE_DIALOG_DISMISSED_NOTE;
  }

  if (
    data.command.execution ||
    data.suggestionStatus === AutoRemediationSuggestionStatus.Approved ||
    data.suggestionStatus === AutoRemediationSuggestionStatus.AutoExecuted
  ) {
    return DECLARED_CODE_DIALOG_APPROVED_NOTE;
  }

  return DECLARED_CODE_DIALOG_WAITING_NOTE;
}

// Why a repository is offered, in the reader's words.
export const DECLARED_CODE_REASON_WORDS: Readonly<
  Record<DeclaredCodeOwnerReason, string>
> = {
  [DeclaredCodeOwnerReason.NamedByTag]: translationKey(
    "A tag of the resource names this repository.",
  ),
  [DeclaredCodeOwnerReason.HasNamedFile]: translationKey(
    "Its {{code}} code has a file named after the resource: {{path}}",
  ),
  [DeclaredCodeOwnerReason.HasCodeOfKind]: translationKey(
    "It holds {{code}} code.",
  ),
  [DeclaredCodeOwnerReason.OnlyRepository]: translationKey(
    "The only repository AI can work in.",
  ),
  [DeclaredCodeOwnerReason.NoEvidence]: translationKey(
    "Nothing says it holds this code.",
  ),
};

/*
 * The repository the dialog starts on: the best one the reader may ask in,
 * or none - a person then picks.
 */
export function getStartingRepositoryId(
  candidates: ReadonlyArray<DeclaredCodeOwnerCandidateJSON>,
): string | null {
  const best: DeclaredCodeOwnerCandidateJSON | undefined = candidates.find(
    (candidate: DeclaredCodeOwnerCandidateJSON): boolean => {
      return candidate.isBest && candidate.canAsk;
    },
  );

  return best ? best.repositoryId : null;
}

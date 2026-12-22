import { getEntityTerm, type SecurityEntityType } from "./caseTerms";

/*
 * A PLAYBOOK RUN WAITING FOR SOMEBODY TO APPROVE ITS NEXT STEP, as the phone
 * shows it: which step, what it would act on, and whether the person reading
 * may approve it.
 *
 * A step marked "needs approval" - every containment step, unless a Security
 * Admin let one run without - holds its run in Waiting for Approval before it
 * does anything (Common/Server/API/SecurityPlaybookRunAPI). The approver sees
 * the users or hosts it would act on, every one ticked, and may leave any out
 * but add none; protected ones are listed and never acted on. Whoever started
 * the run cannot approve its steps - somebody else does - but may reject it.
 *
 * The run's stored steps and results are read defensively: a run written by
 * an older version, or an entry that no longer reads, shows what can be read
 * instead of failing the case's screen.
 */

export const WAITING_FOR_APPROVAL: string = "Waiting for Approval";

// The run statuses, as the server stores them (Common SecurityPlaybookRunStatus).
export const SECURITY_PLAYBOOK_RUN_STATUSES: ReadonlyArray<string> = [
  "Queued",
  "Running",
  WAITING_FOR_APPROVAL,
  // A Page On-Call step waits while OneUptime AI responds first to the case.
  "Waiting for OneUptime AI",
  "Succeeded",
  "Failed",
  "Cancelled",
];

// What became of a target, as the server stores it (Common SecurityPlaybookTargetState).
export type SecurityPlaybookTargetState =
  | "Proposed"
  | "Left Out"
  | "Protected"
  | "Done"
  | "Already Done"
  | "Not Found"
  | "Failed"
  | "Undone";

export const SECURITY_PLAYBOOK_TARGET_STATES: ReadonlyArray<SecurityPlaybookTargetState> =
  [
    "Proposed",
    "Left Out",
    "Protected",
    "Done",
    "Already Done",
    "Not Found",
    "Failed",
    "Undone",
  ];

// Why a step acts on an entity (Common SecurityPlaybookTargetReason).
export type SecurityPlaybookTargetReason =
  | "Grouped On"
  | "Threat Intel"
  // A person picked it on the case: an address they blocked from its plan.
  | "On the Case"
  // Block the Whole Campaign: another address of the case's address's campaign.
  | "In the Campaign";

/*
 * Each action a step can take, by the title the step list reads, as the
 * dashboard titles them (Common/Types/SecurityPlaybook/SecurityPlaybookAction).
 * A step of an action this build does not know reads by the action's name.
 */
export const SECURITY_PLAYBOOK_ACTION_TITLES: Readonly<Record<string, string>> =
  {
    "Assign Case": "Assign the case",
    "Set Case Priority": "Set the priority",
    "Set Case Status": "Set the status",
    "Add Case Note": "Add a note",
    "Add Case Labels": "Add labels",
    "Add Case Tasks": "Add tasks",
    "Check Threat Intel": "Check entities against threat intel",
    "Look Up Entity Activity": "Look up entity activity",
    "Preserve Evidence": "Preserve the evidence",
    "Email People": "Email people",
    "Notify Data Store Owners": "Notify data store owners",
    "Post to Slack": "Post to Slack",
    "Post to Microsoft Teams": "Post to Microsoft Teams",
    "Post Status Page Announcement": "Post a status page announcement",
    "Page On-Call": "Page on-call",
    "Declare Incident": "Declare an incident",
    "Suspend Okta User": "Suspend the user in Okta",
    "End Okta Sessions": "End the user's Okta sessions",
    "Contain CrowdStrike Host": "Contain the host in CrowdStrike",
    "Isolate Defender Device": "Isolate the device in Microsoft Defender",
    "Quarantine NeuVector Workload": "Quarantine the container in NeuVector",
    "Disable Entra ID User": "Disable the user in Microsoft Entra ID",
    "Sign Out Entra ID User": "Sign the user out of Microsoft Entra ID",
    "Suspend Google Workspace User": "Suspend the user in Google Workspace",
    "Sign Out Google Workspace User": "Sign the user out of Google Workspace",
    "Unsuspend Okta User": "Unsuspend the user in Okta",
    "Lift CrowdStrike Containment": "Lift containment in CrowdStrike",
    "Release Defender Device": "Release the device in Microsoft Defender",
    "Unquarantine NeuVector Workload": "Release the container in NeuVector",
    "Enable Entra ID User": "Enable the user in Microsoft Entra ID",
    "Unsuspend Google Workspace User": "Unsuspend the user in Google Workspace",
    "Block Data Store Public Access": "Block public access to data stores",
    "Revoke Data Store Sharing": "Revoke data store sharing",
    "Block Address": "Block the address",
    "Lift Address Block": "Lift the block on the address",
    "Send Webhook": "Send a webhook",
    "Run Workflow": "Run a workflow",
    "Run Runbook": "Run a runbook",
    "Fix With AI": "Fix the code with AI",
    "Stop Run": "Stop the run",
  };

export function getPlaybookActionTitle(action: unknown): string {
  if (typeof action !== "string" || !action) {
    return "";
  }

  return SECURITY_PLAYBOOK_ACTION_TITLES[action] || action;
}

/*
 * How a run started, when nobody started it by hand (Common
 * SecurityPlaybookTrigger), in the words the approval email uses.
 */
const TRIGGER_DESCRIPTIONS: Readonly<Record<string, string>> = {
  "Case Opened": "Started on its own when the case opened",
  "Detection Added": "Started on its own for a new detection",
  "Triaged as Likely Malicious":
    "Started on its own when OneUptime AI read the case as likely malicious",
  // A step OneUptime AI asks about while it works the case (#10352).
  "OneUptime AI":
    "Started on its own by OneUptime AI, which is working the case",
  // An automatic response policy's block, started as the detection was made (#10350).
  "Automatic Response": "Started on its own by an automatic response policy",
};

export interface PlaybookTarget {
  type: SecurityEntityType;
  value: string;
  reason: SecurityPlaybookTargetReason | null;
  state: SecurityPlaybookTargetState;
  // For a protected one: the protected entry it matches.
  protectedBy?: string | undefined;
}

export interface WaitingPlaybookStep {
  runId: string;
  caseId: string;
  playbookName: string;
  // 1 for the run's first step.
  stepNumber: number;
  stepTitle: string;
  // The users or hosts to tick or untick, every one ticked to start with.
  proposed: Array<PlaybookTarget>;
  // The ones on the project's protected list: shown, never acted on.
  protectedTargets: Array<PlaybookTarget>;
  // Who started the run, or how it started on its own.
  startedBy: string;
  startedByUserId: string | null;
  startedAt: string | null;
}

export interface PlaybookRunRecord {
  _id?: unknown;
  securityCaseId?: unknown;
  playbookName?: unknown;
  status?: unknown;
  trigger?: unknown;
  steps?: unknown;
  stepResults?: unknown;
  currentStepIndex?: unknown;
  triggeredByUserId?: unknown;
  triggeredByUser?: { name?: unknown; email?: unknown } | null;
  startedAt?: unknown;
  createdAt?: unknown;
}

function readText(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function readRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function isTargetState(value: unknown): value is SecurityPlaybookTargetState {
  return (SECURITY_PLAYBOOK_TARGET_STATES as ReadonlyArray<unknown>).includes(
    value,
  );
}

// A step's stored targets: an entry without a value, or in a state this build does not know, is dropped.
export function readPlaybookTargets(value: unknown): Array<PlaybookTarget> {
  if (!Array.isArray(value)) {
    return [];
  }

  const targets: Array<PlaybookTarget> = [];

  for (const item of value) {
    const record: Record<string, unknown> | null = readRecord(item);
    const targetValue: string = record ? readText(record["value"]).trim() : "";

    if (!record || !targetValue || !isTargetState(record["state"])) {
      continue;
    }

    const reason: unknown = record["reason"];
    const protectedBy: string = readText(record["protectedBy"]);

    targets.push({
      type: getEntityTerm(record["type"]).type,
      value: targetValue,
      reason:
        reason === "Grouped On" ||
        reason === "Threat Intel" ||
        reason === "On the Case" ||
        reason === "In the Campaign"
          ? reason
          : null,
      state: record["state"],
      ...(protectedBy ? { protectedBy } : {}),
    });
  }

  return targets;
}

function readStepIndex(value: unknown): number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0
    ? value
    : 0;
}

/*
 * The step a run waits on, as the approval shows it, or null for a run that
 * is not waiting for an approval. The step is the run's own snapshot, so a
 * playbook edited after the run started still shows what this run would do.
 */
export function readWaitingPlaybookStep(
  run: PlaybookRunRecord,
): WaitingPlaybookStep | null {
  if (run.status !== WAITING_FOR_APPROVAL) {
    return null;
  }

  const runId: string = readText(run._id);

  if (!runId) {
    return null;
  }

  const index: number = readStepIndex(run.currentStepIndex);
  const steps: Array<unknown> = Array.isArray(run.steps) ? run.steps : [];
  const results: Array<unknown> = Array.isArray(run.stepResults)
    ? run.stepResults
    : [];
  const step: Record<string, unknown> | null = readRecord(steps[index]);
  const result: Record<string, unknown> | null = readRecord(results[index]);
  const action: unknown = step?.["action"] ?? result?.["action"];
  const targets: Array<PlaybookTarget> = readPlaybookTargets(
    result?.["targets"],
  );
  const startedByUserId: string = readText(run.triggeredByUserId);
  const starterName: string =
    readText(run.triggeredByUser?.name) || readText(run.triggeredByUser?.email);
  const startedAt: string = readText(run.startedAt) || readText(run.createdAt);

  return {
    runId,
    caseId: readText(run.securityCaseId),
    // "" for a run whose playbook has no name: the card says "The playbook".
    playbookName: readText(run.playbookName).trim(),
    stepNumber: index + 1,
    stepTitle: getPlaybookActionTitle(action) || `Step ${index + 1}`,
    proposed: targets.filter((target: PlaybookTarget): boolean => {
      return target.state === "Proposed";
    }),
    protectedTargets: targets.filter((target: PlaybookTarget): boolean => {
      return target.state === "Protected";
    }),
    startedBy: startedByUserId
      ? starterName
        ? `Run by ${starterName}`
        : "Run by hand"
      : TRIGGER_DESCRIPTIONS[readText(run.trigger)] || "Started by hand",
    startedByUserId: startedByUserId || null,
    startedAt: startedAt || null,
  };
}

/*
 * Whether this person started the run: they cannot approve its steps, which
 * takes a second person. They may still reject them.
 */
export function didStartPlaybookRun(
  step: Pick<WaitingPlaybookStep, "startedByUserId">,
  userId: string | null | undefined,
): boolean {
  return (
    Boolean(step.startedByUserId) &&
    Boolean(userId) &&
    String(step.startedByUserId).toLowerCase() === String(userId).toLowerCase()
  );
}

export const SELF_APPROVAL_SENTENCE: string =
  "You started this run, so someone else must approve its steps.";

/*
 * What a proposed target is to the case, as the approval says it: what puts
 * it on the attacker's side.
 */
export function describePlaybookTarget(target: PlaybookTarget): string {
  if (target.state === "Protected") {
    return target.protectedBy &&
      target.protectedBy.toLowerCase() !== target.value.toLowerCase()
      ? `Protected (matches ${target.protectedBy}): never acted on`
      : "Protected: never acted on";
  }

  if (target.reason === "On the Case") {
    return "One of the case's addresses";
  }

  if (target.reason === "In the Campaign") {
    return "Sent the same requests with the same tools as the case's address";
  }

  return target.reason === "Threat Intel"
    ? "Known to threat intel"
    : "What the case is grouped on";
}

/*
 * The action that undoes each containment action, as the server pairs them
 * (Common SecurityPlaybookAction's `undoes`): a target the step contained is
 * released with it from the case - the account unsuspended, the host's
 * containment lifted, the device released.
 */
export const SECURITY_PLAYBOOK_UNDO_ACTIONS: Readonly<Record<string, string>> =
  {
    "Suspend Okta User": "Unsuspend Okta User",
    "Contain CrowdStrike Host": "Lift CrowdStrike Containment",
    "Isolate Defender Device": "Release Defender Device",
    "Quarantine NeuVector Workload": "Unquarantine NeuVector Workload",
    "Disable Entra ID User": "Enable Entra ID User",
    "Suspend Google Workspace User": "Unsuspend Google Workspace User",
    "Block Address": "Lift Address Block",
  };

// The run statuses a step's target cannot be undone in: the run is still going.
const STILL_RUNNING: ReadonlyArray<string> = ["Queued", "Running"];

/*
 * A user or host a playbook step contained, which the case's screen can
 * release with the step's undo (POST /security-playbook-run/:runId/undo).
 */
export interface ContainedPlaybookTarget {
  runId: string;
  // The step's id in the run, which its undo names.
  stepId: string;
  // 1 for the run's first step.
  stepNumber: number;
  playbookName: string;
  // "Suspend the user in Okta".
  stepTitle: string;
  // "Unsuspend the user in Okta".
  undoTitle: string;
  target: PlaybookTarget;
}

/*
 * What the case's runs contained and can still be undone, newest run
 * first as the runs are read: each target a containment step acted on
 * (Done), of a run that is not still running - the server refuses an undo
 * until a run stops. A target already released, or one the step never
 * reached, has nothing to undo.
 */
export function readContainedPlaybookTargets(
  runs: Array<PlaybookRunRecord>,
): Array<ContainedPlaybookTarget> {
  const contained: Array<ContainedPlaybookTarget> = [];

  for (const run of runs) {
    const runId: string = readText(run._id);

    if (!runId || STILL_RUNNING.includes(readText(run.status))) {
      continue;
    }

    const steps: Array<unknown> = Array.isArray(run.steps) ? run.steps : [];
    const results: Array<unknown> = Array.isArray(run.stepResults)
      ? run.stepResults
      : [];

    steps.forEach((item: unknown, index: number): void => {
      const step: Record<string, unknown> | null = readRecord(item);
      const stepId: string = step ? readText(step["id"]) : "";
      const action: string = step ? readText(step["action"]) : "";
      const undoAction: string | undefined =
        SECURITY_PLAYBOOK_UNDO_ACTIONS[action];
      const result: Record<string, unknown> | null =
        results
          .map(readRecord)
          .find((candidate: Record<string, unknown> | null): boolean => {
            return Boolean(candidate) && candidate!["stepId"] === stepId;
          }) || null;

      if (!stepId || !undoAction || !result) {
        return;
      }

      for (const target of readPlaybookTargets(result["targets"])) {
        if (target.state !== "Done") {
          continue;
        }

        contained.push({
          runId,
          stepId,
          stepNumber: index + 1,
          playbookName: readText(run.playbookName).trim(),
          stepTitle: getPlaybookActionTitle(action),
          undoTitle: getPlaybookActionTitle(undoAction),
          target,
        });
      }
    });
  }

  return contained;
}

/*
 * What an undo is asked to confirm, as the dashboard asks it: the target
 * gets its access back.
 */
export function describePlaybookUndo(
  contained: ContainedPlaybookTarget,
): string {
  return `${contained.target.value} gets its access back, undoing step ${contained.stepNumber}. Do it once the threat is gone. It is kept on the case's timeline and in the audit log.`;
}

/*
 * The targets an approval keeps, as the server reads them: the values of
 * the ticked ones. Undefined for a step that acts on nobody in particular,
 * which the server reads as every target of the step.
 */
export function getKeptTargetValues(
  step: Pick<WaitingPlaybookStep, "proposed">,
  kept: ReadonlySet<string>,
): Array<string> | undefined {
  if (step.proposed.length === 0) {
    return undefined;
  }

  return step.proposed
    .filter((target: PlaybookTarget): boolean => {
      return kept.has(target.value.toLowerCase());
    })
    .map((target: PlaybookTarget): string => {
      return target.value;
    });
}

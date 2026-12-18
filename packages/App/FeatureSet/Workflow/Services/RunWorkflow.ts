import { loadAllComponentMetadata } from "../Utils/ComponentMetadata";
import TrialFeatureGate, {
  getTrialHeldBackFeatureMessage,
  TrialHeldBackFeature,
  workflowGraphCallsOut,
} from "Common/Server/Utils/Billing/TrialFeatureGate";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import BadDataException from "Common/Types/Exception/BadDataException";
import Exception from "Common/Types/Exception/Exception";
import TimeoutException from "Common/Types/Exception/TimeoutException";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ComponentMetadata, {
  Argument,
  ComponentInputType,
  ComponentType,
  NodeDataProp,
  NodeType,
  Port,
  ReturnValue,
} from "Common/Types/Workflow/Component";
import ComponentID from "Common/Types/Workflow/ComponentID";
import {
  TemplateExpression,
  TemplateExpressionKind,
  parseTemplateExpressions,
} from "Common/Types/Workflow/TemplateSyntax";
import {
  WorkflowStepStatus,
  WorkflowStepTrace,
  WorkflowStepTraceEntry,
  WorkflowStepTraceFieldName,
  WorkflowStepTraceNextStep,
  WorkflowStepTraceWarning,
  appendTraceStep,
  emptyTrace,
  parseTrace,
  sampleTraceValues,
  truncateTraceValue,
  truncateTraceValues,
} from "Common/Types/Workflow/StepTrace";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import { isOutPortFromSettings } from "Common/Types/Workflow/ComponentOutPorts";
import {
  WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE,
  WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE,
  getChildWorkflowArchivedMessage,
} from "Common/Types/Workflow/WorkflowArchive";
import {
  RecordFieldReading,
  RecordFieldReadingKind,
  isEmptyRecordField,
  readRecordField,
  takesEmptyValues,
  whatToDoAboutRecordField,
} from "Common/Types/Workflow/EmptyValues";
import { WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE } from "Common/Types/Workflow/WorkflowProjectBlocked";
import {
  RunAgainColumns,
  getRunAgainColumns,
} from "Common/Types/Workflow/WorkflowRunAgain";
import {
  UnhandledStepFailure,
  getUnhandledStepFailureLogLine,
  isUnhandledStepFailure,
  readUnhandledStepFailures,
} from "Common/Types/Workflow/UnhandledStepFailure";
import {
  getChildWorkflowTurnedOffMessage,
  getWorkflowTestRunLogLine,
} from "Common/Types/Workflow/WorkflowEnabled";
import ProjectService from "Common/Server/Services/ProjectService";
import RunbookVariableService from "Common/Server/Services/RunbookVariableService";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Select from "Common/Server/Types/Database/Select";
import { OAUTH2_TOKEN_REQUEST_TIMEOUT_IN_MS } from "Common/Server/Utils/Workflow/OAuth2TokenClient";
import WorkflowVariableOAuthToken, {
  WorkflowVariableAccessToken,
} from "Common/Server/Utils/Workflow/WorkflowVariableOAuthToken";
import WorkflowPrincipal, {
  WorkflowRunAsGrant,
} from "Common/Server/Utils/Workflow/WorkflowPrincipal";
import WorkflowRunAsAuthority from "Common/Server/Utils/Workflow/WorkflowRunAsAuthority";
import {
  WorkflowRunAs,
  getWorkflowRunAsRunLogLine,
} from "Common/Types/Workflow/WorkflowRunAs";
import {
  WorkflowVariableReference,
  WorkflowVariableScope,
  WorkflowVariableType,
  getWorkflowVariableReferences,
  isOAuth2AccessTokenUsable,
  isOAuth2WorkflowVariable,
  toDateOrNull,
} from "Common/Types/Workflow/WorkflowVariableOAuth";
import ComponentCode, {
  ExecuteChildWorkflow,
  MAX_WORKFLOW_CALL_DEPTH,
  RunReturnType,
} from "Common/Server/Types/Workflow/ComponentCode";
import Components from "Common/Server/Types/Workflow/Components/Index";
import QueueWorkflow, { WorkflowPlanCheck } from "./QueueWorkflow";
import { RunProps } from "Common/Server/Types/Workflow/Workflow";
import WorkflowRunArguments from "../Utils/WorkflowRunArguments";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import Telemetry, { Span, SpanStatusCode } from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetryContext from "Common/Server/Utils/Telemetry/TelemetryContext";
import VMAPI from "Common/Server/Utils/VM/VMAPI";
import RunbookVariable from "Common/Models/DatabaseModels/RunbookVariable";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import WorkflowVariable from "Common/Models/DatabaseModels/WorkflowVariable";
import { toStoredBoolean } from "Common/Types/Database/BooleanColumnValue";
import {
  WORKFLOW_LOG_REDACTED_VALUE,
  getSecretValuesForRedaction,
  getSecretWorkflowVariableValues,
  redactSecretsFromString,
} from "../Utils/SecretRedaction";
import SensitiveValues from "../Utils/SensitiveValues";
import { cutLogText, cutLogValues } from "Common/Types/Workflow/RunLogValues";

const AllComponents: Dictionary<ComponentMetadata> = loadAllComponentMetadata();

export { WORKFLOW_LOG_REDACTED_VALUE };

/*
 * Hard upper bounds on WorkflowLog TEXT/JSONB columns so runaway loops or
 * huge HTTP responses cannot bloat Postgres TOAST tables or OOM workers.
 */
export const DEFAULT_MAX_WORKFLOW_LOG_CHARS: number = 512 * 1024;
export const DEFAULT_MAX_WORKFLOW_RESUME_DATA_BYTES: number = 1024 * 1024;

export function getMaxWorkflowLogChars(): number {
  const raw: string | undefined = process.env["WORKFLOW_MAX_LOG_CHARS"];
  if (!raw) {
    return DEFAULT_MAX_WORKFLOW_LOG_CHARS;
  }
  const parsed: number = parseInt(raw, 10);
  if (!Number.isFinite(parsed) || parsed < 1024) {
    return DEFAULT_MAX_WORKFLOW_LOG_CHARS;
  }
  return parsed;
}

export function getMaxWorkflowResumeDataBytes(): number {
  const raw: string | undefined = process.env["WORKFLOW_MAX_RESUME_DATA_BYTES"];
  if (!raw) {
    return DEFAULT_MAX_WORKFLOW_RESUME_DATA_BYTES;
  }
  const parsed: number = parseInt(raw, 10);
  if (!Number.isFinite(parsed) || parsed < 1024) {
    return DEFAULT_MAX_WORKFLOW_RESUME_DATA_BYTES;
  }
  return parsed;
}

export function capWorkflowLogsText(
  logsText: string,
  maxChars: number = getMaxWorkflowLogChars(),
): string {
  if (logsText.length <= maxChars) {
    return logsText;
  }

  const omitted: number = logsText.length - maxChars;
  const marker: string = `\n... [truncated ${omitted} characters to fit workflow log size limit] ...\n`;
  if (maxChars <= marker.length + 16) {
    return logsText.slice(0, maxChars);
  }

  const available: number = maxChars - marker.length;
  const headChars: number = Math.floor(available / 2);
  const tailChars: number = available - headChars;

  return `${logsText.slice(0, headChars)}${marker}${logsText.slice(logsText.length - tailChars)}`;
}

export function assertResumeDataWithinLimit(
  resumeData: JSONObject,
  maxBytes: number = getMaxWorkflowResumeDataBytes(),
): void {
  const serialized: string = JSON.stringify(resumeData);
  const byteLength: number = Buffer.byteLength(serialized, "utf8");

  if (byteLength > maxBytes) {
    throw new BadDataException(
      `Workflow resume state is too large to suspend (${byteLength} bytes exceeds limit of ${maxBytes} bytes). Reduce large outputs stored before the Sleep step.`,
    );
  }
}

type SensitiveWorkflowField =
  | Pick<Argument, "id" | "isSensitive">
  | Pick<ReturnValue, "id" | "isSensitive">;

/**
 * Return a copy that is safe to persist in WorkflowLog. Component execution
 * continues to use the original values.
 */
export function redactSensitiveComponentValuesForLogs(
  values: JSONObject,
  fields: Array<SensitiveWorkflowField>,
): JSONObject {
  const sensitiveFieldIds: Set<string> = new Set(
    fields
      .filter((field: SensitiveWorkflowField) => {
        return field.isSensitive === true;
      })
      .map((field: SensitiveWorkflowField) => {
        return field.id;
      }),
  );

  const loggableValues: JSONObject = {};

  for (const key of Object.keys(values)) {
    loggableValues[key] = sensitiveFieldIds.has(key)
      ? WORKFLOW_LOG_REDACTED_VALUE
      : values[key]!;
  }

  return loggableValues;
}

type RedactSecretValuesFunction = (
  value: JSONValue,
  secrets: Array<string>,
  seenObjects?: WeakSet<Record<string, unknown>>,
) => JSONValue;

/**
 * Recursively scrub secret-variable contents from structured trace data.
 * Both keys and values are scrubbed: workflow variables can be substituted
 * into JSON property names (for example, an HTTP header name), so leaving keys
 * untouched would still allow the persisted trace to disclose a secret.
 */
const redactSecretValues: RedactSecretValuesFunction = (
  value: JSONValue,
  secrets: Array<string>,
  seenObjects: WeakSet<Record<string, unknown>> = new WeakSet<
    Record<string, unknown>
  >(),
): JSONValue => {
  if (typeof value === "string") {
    return redactSecretsFromString(value, secrets);
  }

  if (value === null || value === undefined || typeof value !== "object") {
    return value;
  }

  const objectValue: Record<string, unknown> = value as unknown as Record<
    string,
    unknown
  >;

  if (seenObjects.has(objectValue)) {
    return "[value could not be recorded]";
  }

  seenObjects.add(objectValue);

  try {
    if (Array.isArray(value)) {
      return value.map((item: JSONValue) => {
        return redactSecretValues(item, secrets, seenObjects);
      });
    }

    /*
     * Database-property values such as URL and ObjectID expose the JSON shape
     * that will actually be persisted. Redact that shape rather than walking
     * private implementation fields, and handle Date the same way.
     */
    const serializableValue: { toJSON?: (() => unknown) | undefined } =
      value as unknown as { toJSON?: (() => unknown) | undefined };

    if (typeof serializableValue.toJSON === "function") {
      try {
        const serializedValue: unknown = serializableValue.toJSON();

        if (serializedValue !== value) {
          return redactSecretValues(
            serializedValue as JSONValue,
            secrets,
            seenObjects,
          );
        }
      } catch {
        // Fall through to enumerable fields.
      }
    }

    const redactedObject: JSONObject = {};

    for (const key of Object.keys(value)) {
      const redactedKey: string = redactSecretsFromString(key, secrets);

      redactedObject[redactedKey] = redactSecretValues(
        (value as JSONObject)[key] as JSONValue,
        secrets,
        seenObjects,
      );
    }

    return redactedObject;
  } finally {
    seenObjects.delete(objectValue);
  }
};

type RedactTraceWarningFunction = (
  warning: WorkflowStepTraceWarning,
  secrets: Array<string>,
) => WorkflowStepTraceWarning;

/*
 * A warning quotes what the step was configured with - the references that
 * did not resolve, the variable whose token could not be refreshed - so it is
 * scrubbed like any other text the run persists.
 */
const redactTraceWarning: RedactTraceWarningFunction = (
  warning: WorkflowStepTraceWarning,
  secrets: Array<string>,
): WorkflowStepTraceWarning => {
  const redacted: WorkflowStepTraceWarning = {
    message: redactSecretsFromString(String(warning.message || ""), secrets),
  };

  if (warning.argumentId) {
    redacted.argumentId = warning.argumentId;
  }

  if (Array.isArray(warning.unresolvedReferences)) {
    redacted.unresolvedReferences = warning.unresolvedReferences.map(
      (reference: string): string => {
        return redactSecretsFromString(String(reference), secrets);
      },
    );
  }

  return redacted;
};

type RedactWorkflowStepTraceFunction = (
  trace: WorkflowStepTrace,
  secrets: Array<string>,
) => WorkflowStepTrace;

/**
 * Scrub the user-controlled payload fields without rewriting trace structure.
 *
 * A secret can be any string, including schema words such as `steps`,
 * `status`, or `Success`. Recursively redacting the whole trace would rename
 * those keys or alter bookkeeping values, making a valid persisted trace look
 * empty or corrupt when it is read back.
 */
const redactWorkflowStepTrace: RedactWorkflowStepTraceFunction = (
  trace: WorkflowStepTrace,
  secrets: Array<string>,
): WorkflowStepTrace => {
  const redacted: WorkflowStepTrace = {
    ...trace,
    steps: trace.steps.map((entry: WorkflowStepTraceEntry) => {
      const redactedEntry: WorkflowStepTraceEntry = {
        ...entry,
        argumentValues: redactSecretValues(
          entry.argumentValues,
          secrets,
        ) as JSONObject,
        returnValues: redactSecretValues(
          entry.returnValues,
          secrets,
        ) as JSONObject,
        errorMessage: entry.errorMessage
          ? redactSecretsFromString(entry.errorMessage, secrets)
          : undefined,
      };

      if (entry.executedPortReason) {
        redactedEntry.executedPortReason = redactSecretsFromString(
          String(entry.executedPortReason),
          secrets,
        );
      }

      if (entry.argumentTemplates) {
        redactedEntry.argumentTemplates = redactSecretValues(
          entry.argumentTemplates,
          secrets,
        ) as JSONObject;
      }

      if (entry.returnValueSamples) {
        redactedEntry.returnValueSamples = redactSecretValues(
          entry.returnValueSamples,
          secrets,
        ) as JSONObject;
      }

      if (Array.isArray(entry.warnings)) {
        redactedEntry.warnings = entry.warnings.map(
          (warning: WorkflowStepTraceWarning): WorkflowStepTraceWarning => {
            return redactTraceWarning(warning, secrets);
          },
        );
      }

      return redactedEntry;
    }),
  };

  if (trace.runErrorMessage) {
    redacted.runErrorMessage = redactSecretsFromString(
      trace.runErrorMessage,
      secrets,
    );
  }

  return redacted;
};

export function getRemainingWorkflowTimeInMs(
  deadlineAtInMs: number,
  nowInMs: number = Date.now(),
): number {
  return Math.max(0, deadlineAtInMs - nowInMs);
}

/**
 * What {{local.variables.X}} / {{global.variables.X}} resolves to. A Static
 * variable is its content; an OAuth 2.0 variable is its current access token,
 * which refreshOAuthVariablesUsedByComponent keeps fresh before any step that
 * uses it runs.
 */
export function getWorkflowVariableValue(variable: WorkflowVariable): string {
  if (isOAuth2WorkflowVariable(variable.variableType)) {
    return variable.oauthAccessToken || "";
  }

  return variable.content as string;
}

/*
 * The variable a reference resolves to. getVariables loads local variables by
 * workflowId and global ones with a null workflowId, so workflowId is the
 * scope. When two rows share a name, the LAST one wins, because that is the one
 * whose value getVariables left in the storage map.
 */
function findVariableForReference(
  variables: Array<WorkflowVariable>,
  reference: WorkflowVariableReference,
): WorkflowVariable | undefined {
  for (let index: number = variables.length - 1; index >= 0; index--) {
    const variable: WorkflowVariable = variables[index]!;
    const isLocal: boolean = Boolean(variable.workflowId);

    if (
      variable.name === reference.name &&
      isLocal === (reference.scope === WorkflowVariableScope.Local)
    ) {
      return variable;
    }
  }

  return undefined;
}

export interface StorageMap {
  local: {
    variables: Dictionary<string>;
    components: {
      [x: string]: {
        returnValues: JSONObject;
      };
    };
  };
  global: {
    variables: Dictionary<string>;
  };
}

export interface RunStackItem {
  node: NodeDataProp;
  outPorts: Dictionary<Array<string>>; // portId <-> [ComponentIds]
}

export interface RunStack {
  stack: Dictionary<RunStackItem>;
  startWithComponentId: string;
}

export default class RunWorkflow {
  private logs: Array<string> = [];
  /*
   * The secret contents of the run's variables, once they are read: taken
   * out of every value the log writes before it is cut (#11476), and out of
   * the whole log again before it is stored (cleanLogs).
   */
  private secrets: Array<string> = [];
  /*
   * The values steps marked sensitive and returned, carried to the end of
   * the run so a later step handed one does not log it (SensitiveValues).
   */
  private sensitiveValues: SensitiveValues = new SensitiveValues();
  private workflowId: ObjectID | null = null;
  // For the audit trail of what the run's steps change (WorkflowPrincipal).
  private workflowName: string | null = null;
  /*
   * What the run's steps act as (#9695): the workflow's Run As, checked
   * against the person who gave it as the run starts or carries on
   * (WorkflowRunAsAuthority.resolveForRun). The default permissions until
   * then.
   */
  private runAs: WorkflowRunAsGrant = { runAs: WorkflowRunAs.Default };
  private projectId: ObjectID | null = null;
  private workflowLogId: ObjectID | null = null;
  private callChain: Array<string> = [];
  private workflowDeadlineAtInMs: number = 0;
  private stepTrace: WorkflowStepTrace = emptyTrace();
  /*
   * The run stack as the graph draws it, before any narrowing to a single
   * step. Only read to name the steps a port is wired to.
   */
  private graphRunStack: RunStack | null = null;
  /*
   * What the runner noticed about the step now running that did not stop it,
   * such as a {{...}} that resolved to nothing. Gathered while the step is
   * prepared, written to the run log as it happens, and handed to the step's
   * trace entry by recordStep, which starts the next step afresh.
   */
  private currentStepWarnings: Array<WorkflowStepTraceWarning> = [];
  /*
   * Whether the failure that ends the run is already on a step's trace entry.
   * When it is not - a timeout between steps, a cycle, a failure before the
   * first step - the trace carries the reason itself, or the Steps view would
   * show a run that stopped for no reason it could see.
   */
  private isRunFailureOnAStep: boolean = false;
  /*
   * The steps that left by their Error output with nothing connected to it
   * (Types/Workflow/UnhandledStepFailure). The run carries on with whatever
   * else is pending, as it always did, and ends as failed rather than as a
   * success. Kept across a Sleep step in the run's resume data.
   */
  private unhandledStepFailures: Array<UnhandledStepFailure> = [];
  /*
   * An OAuth token whose expiry is unknown is fetched once per run: a token
   * fetched at or after this moment is reused by later steps, one fetched
   * before it is not. A resumed run is a new RunWorkflow, so it fetches again.
   */
  private runStartedAt: Date = new Date();
  private isDryRun: boolean = false;
  private isResumeRun: boolean = false;
  private failOnUnresolvedReferences: boolean = false;

  /**
   * Pure / side-effect-free components that execute for real during a Dry-Run
   * so triggers, branches, conditions, loops, transforms, and template
   * resolution can be verified end-to-end without touching external systems or
   * mutating database records.
   */
  public static isDryRunSideEffectComponent(node: NodeDataProp): boolean {
    if (node.componentType === ComponentType.Trigger) {
      return false;
    }

    const metadataId: string = node.metadata?.id || node.metadataId || "";

    const safeNonMutatingIds: ReadonlySet<string> = new Set<string>([
      ComponentID.IfElse,
      ComponentID.Switch,
      ComponentID.Log,
      ComponentID.JsonToText,
      ComponentID.TextToJson,
      ComponentID.MergeJson,
      ComponentID.TransformData,
      ComponentID.ForEach,
    ]);

    if (safeNonMutatingIds.has(metadataId)) {
      return false;
    }

    // Read-only database queries do not mutate state and let branches inspect records.
    if (metadataId.endsWith("-find-one") || metadataId.endsWith("-find-many")) {
      return false;
    }

    return true;
  }

  /**
   * Simulates a side-effect component during a Dry-Run: logs what would have
   * executed, returns a structured simulated payload, and takes the component's
   * normal success/out port so downstream steps can continue to be evaluated.
   */
  public simulateDryRunComponent(
    args: JSONObject,
    node: NodeDataProp,
  ): RunReturnType {
    const title: string = node.metadata?.title || node.metadataId;
    const summary: string = `[Dry run] Would execute ${title} (${node.id})`;
    this.log(`${summary} — skipped external side effect in dry-run mode.`);

    const outPorts: Array<Port> = node.metadata?.outPorts || [];
    const executePort: Port | undefined =
      outPorts.find((p: Port) => {
        return p.id === "success" || p.id === "out";
      }) ||
      outPorts.find((p: Port) => {
        return p.id !== "error";
      });

    const returnValues: JSONObject = {
      dryRun: true,
      simulatedMessage: summary,
      resolvedArguments: redactSensitiveComponentValuesForLogs(
        args,
        node.metadata?.arguments || [],
      ),
    };

    return {
      returnValues,
      executePort,
    };
  }

  private getRemainingExecutionTimeInMs(): number {
    return getRemainingWorkflowTimeInMs(this.workflowDeadlineAtInMs);
  }

  private getLogAttributes(): LogAttributes {
    return {
      workflowId: this.workflowId?.toString(),
      projectId: this.projectId?.toString(),
      workflowLogId: this.workflowLogId?.toString(),
    } as LogAttributes;
  }

  /*
   * A queued run of a workflow that has since been archived. One that has a
   * log (queued from the Run button, a webhook, ...) is closed with a line
   * saying why it did not run. A scheduled firing has no log yet: it gets
   * none - a skipped tick is not a run - and the schedule it came from is
   * removed, so it does not fire again.
   */
  private async stopRunOfArchivedWorkflow(runProps: RunProps): Promise<void> {
    if (runProps.workflowLogId) {
      const existingLog: WorkflowLog | null =
        await WorkflowLogService.findOneById({
          id: runProps.workflowLogId,
          select: {
            logs: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (existingLog?.logs) {
        this.logs = [existingLog.logs as string];
      }

      this.log(WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE);

      await WorkflowLogService.updateColumnsByIdWithoutHooks({
        id: runProps.workflowLogId,
        data: {
          workflowStatus: WorkflowStatus.Error,
          logs: this.formatLogsForPersistence(),
          completedAt: OneUptimeDate.getCurrentDate(),
        },
      });

      return;
    }

    logger.debug(
      "A scheduled run of an archived workflow came due. Skipping it and removing its schedule.",
      this.getLogAttributes(),
    );

    try {
      await QueueWorkflow.removeWorkflow(runProps.workflowId);
    } catch (err) {
      logger.error(err, this.getLogAttributes());
    }
  }

  /*
   * A run of a blocked project's workflow does not start, or carry on after
   * a Sleep step. A run with a log has it closed as cancelled; a schedule's
   * firing has none and is skipped, and the schedule is kept, so it fires
   * again once the project is unblocked.
   */
  private async stopRunOfBlockedProject(runProps: RunProps): Promise<void> {
    await this.stopRunBeforeStart(
      runProps,
      WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE,
    );
  }

  /*
   * A run that may not start: its log, if it has one, says why and the run
   * ends in error. A scheduled firing with no log yet is skipped.
   */
  private async stopRunBeforeStart(
    runProps: RunProps,
    reason: string,
  ): Promise<void> {
    if (!runProps.workflowLogId) {
      logger.debug(
        `A scheduled run of a workflow came due and may not start: ${reason}`,
        this.getLogAttributes(),
      );
      return;
    }

    const existingLog: WorkflowLog | null =
      await WorkflowLogService.findOneById({
        id: runProps.workflowLogId,
        select: {
          logs: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (existingLog?.logs) {
      this.logs = [existingLog.logs as string];
    }

    this.log(reason);

    // A run asleep in a Sleep step is not woken again.
    await WorkflowLogService.updateColumnsByIdWithoutHooks({
      id: runProps.workflowLogId,
      data: {
        workflowStatus: WorkflowStatus.Error,
        logs: this.formatLogsForPersistence(),
        completedAt: OneUptimeDate.getCurrentDate(),
        resumeData: null!,
        resumeAt: null!,
      },
    });
  }

  /*
   * The row of a schedule's firing that the project's plan refused
   * (#12521), written as QueueWorkflow.addWorkflowToQueue writes a refused
   * run's: Execution Exceeded Current Plan, the refusal its only line, and
   * what the firing started with, so a person can run it again. It is not
   * a run, so it does not count towards the plan (#12482).
   */
  private async recordFiringRefusedByPlan(data: {
    workflowId: ObjectID;
    projectId: ObjectID;
    runAgain: RunAgainColumns;
    refusal: string;
  }): Promise<void> {
    logger.debug(
      "A scheduled run of a workflow came due, and the project's plan refused it. Skipping it and keeping its schedule.",
      this.getLogAttributes(),
    );

    const runLog: WorkflowLog = new WorkflowLog();
    runLog.workflowId = data.workflowId;
    runLog.projectId = data.projectId;
    runLog.workflowStatus = WorkflowStatus.WorkflowCountExceeded;
    runLog.canRunAgain = data.runAgain.canRunAgain;

    if (data.runAgain.triggerValues) {
      runLog.triggerValues = data.runAgain.triggerValues;
    }

    runLog.logs = `${OneUptimeDate.getCurrentDateAsFormattedString({
      showSeconds: true,
    })}: ${data.refusal}`;

    await WorkflowLogService.create({
      data: runLog,
      props: {
        isRoot: true,
      },
    });
  }

  private static recordWorkflowRunMetric(data: {
    outcome: "success" | "error" | "timeout" | "suspended" | "cancelled";
    mode: "live" | "dry_run" | "test_run";
    startNs: bigint;
  }): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled !== "function" ||
        !Telemetry.isMetricsEnabled()
      ) {
        return;
      }

      const attrs: Record<string, string> = {
        outcome: data.outcome,
        mode: data.mode,
      };
      if (typeof AppMetrics.getWorkflowRunCounter === "function") {
        AppMetrics.getWorkflowRunCounter().add(1, attrs);
      }
      if (typeof AppMetrics.getWorkflowRunDuration === "function") {
        AppMetrics.getWorkflowRunDuration().record(
          Number(process.hrtime.bigint() - data.startNs) / 1e6,
          attrs,
        );
      }
    } catch {
      // Metrics must never break workflow execution.
    }
  }

  private static recordWorkflowComponentMetric(data: {
    componentId: string;
    outcome: "success" | "error";
    startNs: bigint;
  }): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled !== "function" ||
        !Telemetry.isMetricsEnabled()
      ) {
        return;
      }

      const rawId: string = data.componentId || "unknown";
      const componentId: string =
        rawId.length > 64 ? rawId.slice(0, 64) : rawId;
      const attrs: Record<string, string> = {
        "workflow.component.id": componentId,
        outcome: data.outcome,
      };
      if (typeof AppMetrics.getWorkflowComponentCounter === "function") {
        AppMetrics.getWorkflowComponentCounter().add(1, attrs);
      }
      if (typeof AppMetrics.getWorkflowComponentDuration === "function") {
        AppMetrics.getWorkflowComponentDuration().record(
          Number(process.hrtime.bigint() - data.startNs) / 1e6,
          attrs,
        );
      }
    } catch {
      // Metrics must never break workflow component execution.
    }
  }

  public async runWorkflow(runProps: RunProps): Promise<void> {
    const runStartNs: bigint = process.hrtime.bigint();
    const runMode: "live" | "dry_run" | "test_run" =
      runProps.isDryRun === true
        ? "dry_run"
        : runProps.isTestRun === true
          ? "test_run"
          : "live";

    TelemetryContext.setAttributes({
      workflowId: runProps.workflowId?.toString(),
      workflowLogId: runProps.workflowLogId?.toString(),
    });

    return Telemetry.startActiveSpan<Promise<void>>({
      name: "Workflow.runWorkflow",
      options: {
        attributes: {
          "workflow.mode": runMode,
          "workflow.is_resume": Boolean(runProps.isResume),
        },
      },
      fn: async (span: Span): Promise<void> => {
        const outcome:
          | "success"
          | "error"
          | "timeout"
          | "suspended"
          | "cancelled" = await this.executeWorkflowRun(runProps);

        RunWorkflow.recordWorkflowRunMetric({
          outcome,
          mode: runMode,
          startNs: runStartNs,
        });

        span.setAttribute("workflow.outcome", outcome);
        if (outcome === "error" || outcome === "timeout") {
          span.setStatus({ code: SpanStatusCode.ERROR });
        } else {
          span.setStatus({ code: SpanStatusCode.OK });
        }
        Telemetry.endSpan(span);
      },
    });
  }

  private async executeWorkflowRun(
    runProps: RunProps,
  ): Promise<"success" | "error" | "timeout" | "suspended" | "cancelled"> {
    // get nodes and edges.

    let variables: Array<WorkflowVariable> = [];

    try {
      this.workflowId = runProps.workflowId;
      this.workflowLogId = runProps.workflowLogId;
      this.callChain = runProps.callChain || [];
      this.runStartedAt = new Date();
      this.isDryRun = runProps.isDryRun === true;
      this.isResumeRun = runProps.isResume === true;
      this.failOnUnresolvedReferences =
        runProps.failOnUnresolvedReferences === true;

      if (this.isDryRun) {
        this.stepTrace = {
          ...this.stepTrace,
          isDryRun: true,
        };
        this.log(
          "Dry run (simulated): evaluating triggers, conditions, branches, and templates without executing external side effects.",
        );
      }

      /*
       * A test run - a person ran the workflow from its Builder while it was
       * turned off - opens its log by saying so, and who started it. The row
       * QueueWorkflow wrote says it too, but this run's log replaces that
       * when it is saved, so it is said again, first, before anything that
       * could fail. A resumed run keeps the log it had.
       */
      if (runProps.isTestRun && !runProps.isResume) {
        this.log(
          getWorkflowTestRunLogLine({ startedBy: runProps.testRunStartedBy }),
        );
      }

      let didWorkflowErrorOut: boolean = false;
      this.workflowDeadlineAtInMs = Date.now() + Math.max(runProps.timeout, 0);

      const workflow: Workflow | null = await WorkflowService.findOneById({
        id: runProps.workflowId,
        select: {
          graph: true,
          projectId: true,
          isEnabled: true,
          isArchived: true,
          name: true,
          runAs: true,
          runAsCustomRoleId: true,
          runAsGivenByUserId: true,
          runAsGivenByApiKeyId: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!workflow) {
        throw new BadDataException("Workflow not found");
      }

      this.workflowName = workflow.name || null;

      if (!workflow.graph) {
        throw new BadDataException("Workflow graph not found");
      }

      this.projectId = workflow.projectId || null;

      if (this.projectId) {
        TelemetryContext.setAttributes({
          projectId: this.projectId.toString(),
        });
      }

      /*
       * Resume path: this run was previously suspended by a Sleep step. Load the
       * persisted execution state and prior logs from the WorkflowLog so we can
       * continue from where we left off instead of starting at the trigger.
       */
      let resumeState: {
        pendingStack: Array<string>;
        executedComponents: Array<string>;
        componentReturnValues: JSONObject;
      } | null = null;

      if (runProps.isResume) {
        if (!runProps.workflowLogId) {
          throw new BadDataException(
            "Cannot resume a workflow run without a workflow log id.",
          );
        }

        const existingLog: WorkflowLog | null =
          await WorkflowLogService.findOneById({
            id: runProps.workflowLogId,
            select: {
              resumeData: true,
              logs: true,
              stepTrace: true,
              isTestRun: true,
              workflowStatus: true,
            },
            props: {
              isRoot: true,
            },
          });

        if (
          existingLog &&
          !existingLog.resumeData &&
          existingLog.workflowStatus &&
          existingLog.workflowStatus !== WorkflowStatus.Waiting
        ) {
          logger.debug(
            `Skipping stale resume job for workflow log ${runProps.workflowLogId.toString()} (already ${existingLog.workflowStatus}).`,
            this.getLogAttributes(),
          );
          return "cancelled";
        }

        if (!existingLog || !existingLog.resumeData) {
          throw new BadDataException(
            "Cannot resume workflow run: execution state not found. The run may have already completed or been cleaned up.",
          );
        }

        // Seed in-memory logs with what was written before the run suspended.
        if (existingLog.logs) {
          this.logs = [existingLog.logs as string];
        }

        /*
         * And the trace, so a run that slept reads as one continuous list of
         * steps rather than restarting at whatever ran after it woke up. It
         * is not sleeping any more, so it no longer says when it carries on.
         */
        const restoredTrace: WorkflowStepTrace = parseTrace(
          (existingLog.stepTrace as JSONValue) || null,
        );

        delete restoredTrace.resumesAt;

        this.stepTrace = restoredTrace;

        const persisted: JSONObject = existingLog.resumeData as JSONObject;

        resumeState = {
          pendingStack: (persisted["pendingStack"] as Array<string>) || [],
          executedComponents:
            (persisted["executedComponents"] as Array<string>) || [],
          componentReturnValues:
            (persisted["componentReturnValues"] as JSONObject) || {},
        };

        // A step that failed unhandled before the run slept still fails it.
        this.unhandledStepFailures = readUnhandledStepFailures(
          persisted["unhandledStepFailures"],
        );

        /*
         * If the workflow was archived or disabled while it was waiting,
         * cancel the run.
         *
         * All WorkflowLog status stamps in this file use the hookless
         * fast-path: WorkflowLog has no workflow/audit/realtime decorators
         * and no service update hooks, so the full update pipeline is pure
         * overhead for these per-run bookkeeping writes (the dashboard log
         * viewer polls; it does not rely on realtime events).
         */
        if (workflow.isArchived) {
          this.log(WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE);
          await WorkflowLogService.updateColumnsByIdWithoutHooks({
            id: runProps.workflowLogId,
            data: {
              workflowStatus: WorkflowStatus.Error,
              logs: this.formatLogsForPersistence(),
              completedAt: OneUptimeDate.getCurrentDate(),
              resumeData: null!,
              resumeAt: null!,
            },
          });
          return "cancelled";
        }

        /*
         * Turning a workflow off is how a live one is paused, so a run its
         * trigger started, asleep when that happened, is cancelled. A test
         * run was started while the workflow was off: the switch is no reason
         * to stop it now, and it carries on as it would have without the
         * Sleep, or a workflow with a Sleep step could never be tested.
         */
        if (!workflow.isEnabled && !existingLog.isTestRun) {
          this.log(
            "Workflow was disabled while it was waiting. Cancelling the run.",
          );
          await WorkflowLogService.updateColumnsByIdWithoutHooks({
            id: runProps.workflowLogId,
            data: {
              workflowStatus: WorkflowStatus.Error,
              logs: this.formatLogsForPersistence(),
              completedAt: OneUptimeDate.getCurrentDate(),
              resumeData: null!,
              resumeAt: null!,
            },
          });
          return "cancelled";
        }
      }

      /*
       * The queue refuses to start a run of an archived workflow, but a run
       * can be in the queue already when the workflow is archived - queued a
       * moment before, or the next firing of a schedule whose job was not yet
       * removed. It does not start.
       */
      if (workflow.isArchived && !runProps.isResume) {
        await this.stopRunOfArchivedWorkflow(runProps);
        return "cancelled";
      }

      /*
       * A project a master admin blocked runs nothing until it is unblocked.
       * The queue refuses new runs (QueueWorkflow.addWorkflowToQueue); these
       * got past it before the block - a run already queued, the next firing
       * of a schedule, a run waking from a Sleep step - and are stopped here,
       * after an archived or turned-off workflow has given its own answer.
       */
      if (
        workflow.projectId &&
        (await ProjectService.isProjectBlocked(workflow.projectId))
      ) {
        await this.stopRunOfBlockedProject(runProps);
        return "cancelled";
      }

      /*
       * A workflow with a step that runs code or calls out is held back from
       * a trial without a card (TrialFeatureGate) - saved before that was
       * asked, or queued before the card was removed. It does not start, and
       * its log says what would let it.
       */
      if (
        workflow.projectId &&
        workflowGraphCallsOut(workflow.graph) &&
        !(await TrialFeatureGate.mayUse(workflow.projectId))
      ) {
        await this.stopRunBeforeStart(
          runProps,
          getTrialHeldBackFeatureMessage(TrialHeldBackFeature.Workflows),
        );
        return "cancelled";
      }

      /*
       * What the run started with, when its job was too large to carry it
       * (#12155): read back from where QueueWorkflow kept it, before
       * anything uses it. A run whose values are gone stops here, before
       * its first step, and its log says why.
       */
      if (runProps.argumentsKeptOn && !runProps.isResume) {
        runProps.arguments = await WorkflowRunArguments.read({
          workflowLogId: runProps.workflowLogId,
          keptOn: runProps.argumentsKeptOn,
        });
      }

      let createdRunLogNow: boolean = false;
      if (!runProps.workflowLogId) {
        const runAgain: RunAgainColumns = getRunAgainColumns({
          returnValues: runProps.arguments,
          runOnlyComponentId: runProps.runOnlyComponentId,
        });

        /*
         * A schedule's firing asks the project's plan first, as a run queued
         * any other way does (QueueWorkflow.addWorkflowToQueue). Its schedule
         * was asked only when it was registered, so a project at its plan's
         * limit kept running every schedule it had, and their runs kept it
         * at the limit (#12521). Refused, the firing does not run, and its
         * row says why in the words a refused webhook run's does. Its
         * schedule is kept, so it runs again once the project's runs in the
         * last 30 days are under the limit. With billing off there is no
         * plan, and nothing is read.
         */
        const planCheck: WorkflowPlanCheck = await QueueWorkflow.checkPlan(
          workflow.projectId!,
        );

        if (planCheck.refusal) {
          await this.recordFiringRefusedByPlan({
            workflowId: runProps.workflowId,
            projectId: workflow.projectId!,
            runAgain: runAgain,
            refusal: planCheck.refusal,
          });
          return "cancelled";
        }

        /*
         * Create the workflow log already in Running state with startedAt and
         * default runAs so scheduled runs do not need separate startup UPDATEs.
         */
        const runLog: WorkflowLog = new WorkflowLog();
        runLog.workflowId = runProps.workflowId;
        runLog.projectId = workflow.projectId!;
        runLog.workflowStatus = WorkflowStatus.Running;
        runLog.startedAt = OneUptimeDate.getCurrentDate();
        runLog.runAs = WorkflowRunAs.Default;
        runLog.canRunAgain = runAgain.canRunAgain;

        if (runAgain.triggerValues) {
          runLog.triggerValues = runAgain.triggerValues;
        }

        runLog.logs =
          OneUptimeDate.getCurrentDateAsFormattedString({
            showSeconds: true,
          }) + `: Workflow ${runProps.workflowId.toString()} Scheduled.`;

        runProps.workflowLogId = (
          await WorkflowLogService.create({
            data: runLog,
            props: {
              isRoot: true,
            },
          })
        ).id!;
        createdRunLogNow = true;

        /*
         * A schedule's firing is one of the plan's runs, as a run queued any
         * other way is (QueueWorkflow.addWorkflowToQueue counts those): it is
         * added to the count kept in Valkey as its row is written, so that
         * count agrees with Postgres's until it is read again (#12482). Only
         * where there is a plan, whose runs are counted.
         */
        if (planCheck.plan) {
          await QueueWorkflow.incrementMonthlyWorkflowRunCount(
            workflow.projectId!,
          );
        }
      }

      /*
       * What the steps act as (#9695): the workflow's Run As as it is now -
       * for a run carrying on after a Sleep step too, which acts as the
       * workflow does when it wakes - checked against whoever gave it, a
       * person or a project API key (#9765), as they are in the project now.
       * Refused, the run stops here, before any step, and says why and who
       * can put it right.
       */
      this.runAs = await WorkflowRunAsAuthority.resolveForRun({
        projectId: workflow.projectId!,
        setting: {
          runAs: workflow.runAs,
          customRoleId: workflow.runAsCustomRoleId,
        },
        givenByUserId: workflow.runAsGivenByUserId,
        givenByApiKeyId: workflow.runAsGivenByApiKeyId,
      });

      /*
       * Coalesce Running status, startedAt, and Run As columns into a single
       * startup DB write (or skip entirely for newly-created Default scheduled
       * runs that already persisted those exact values on insert).
       */
      await this.recordStartupAndRunAs({
        workflowLogId: runProps.workflowLogId,
        isResume: runProps.isResume === true,
        createdRunLogNow: createdRunLogNow,
      });

      // form a run stack.

      let runStack: RunStack = await this.makeRunStack(workflow.graph);

      /*
       * The graph as drawn, kept even when the run is narrowed below: a step's
       * trace entry names the steps its port is wired to, and a test of one
       * step should still say what would have run next.
       */
      this.graphRunStack = runStack;

      /*
       * "Run just this step": narrow the stack to the one component and start
       * there. Its out ports are dropped so nothing downstream follows, and
       * because this happens after makeRunStack the component still gets its
       * real metadata and arguments.
       *
       * Any {{...}} the step reads from another component resolves to nothing,
       * since nothing else ran — the runner already logs a warning naming each
       * reference that did not resolve, which is the honest outcome rather
       * than a silent empty value. The trace is marked as a test of one step,
       * so the Steps view can say why.
       */
      if (runProps.runOnlyComponentId) {
        runStack = this.narrowRunStackToSingleComponent(
          runStack,
          runProps.runOnlyComponentId,
        );

        this.stepTrace = {
          ...this.stepTrace,
          singleStepComponentId: runProps.runOnlyComponentId,
        };
      }

      /*
       * Guard against workflows that have no executable entry point. This
       * commonly happens when:
       *   - The workflow graph is empty (no nodes at all).
       *   - The graph has components but no Trigger node to start from.
       * Without this check, the runner would push an empty-string component
       * id onto the execution stack and fail with a confusing
       * "Component with ID  not found" error.
       */
      if (
        !runProps.isResume &&
        (Object.keys(runStack.stack).length === 0 ||
          !runStack.startWithComponentId)
      ) {
        throw new BadDataException(
          "This workflow has no components to execute. Please open the workflow and add a Trigger (e.g. a Manual trigger) along with at least one component connected to it.",
        );
      }

      const getVariableResult: {
        storageMap: StorageMap;
        variables: Array<WorkflowVariable>;
      } = await this.getVariables(workflow.projectId!, workflow.id!);

      // get storage map with variables.
      const storageMap: StorageMap = getVariableResult.storageMap;
      variables = getVariableResult.variables;

      // Taken out of every value the log writes from now on, before it is cut.
      this.secrets = getSecretWorkflowVariableValues(variables);

      /*
       * A workflow that runs as more than Default reads only its own
       * variables (#9695): anyone who may edit workflow variables may change
       * the project's global ones, and with them what its steps do with its
       * permissions. Saving such a graph is refused when it names them
       * (WorkflowService.assertNoGlobalVariables); here they are not there to
       * read at all, nor refreshed (refreshOAuthVariablesUsedByComponent).
       * Every variable is still redacted from the run's logs.
       */
      RunWorkflow.withholdGlobalVariables({
        runAs: this.runAs,
        storageMap: storageMap,
      });

      /*
       * Seed the execution state. On a fresh run we start at the trigger with
       * an empty history. On a resume we restore the accumulated component
       * return values, the queue of components still pending, and the set of
       * components already executed (so cycle-detection stays valid). Variables
       * are intentionally NOT persisted — they are re-read fresh above so
       * secrets never live in resumeData.
       */
      let executeComponentId: string = runStack.startWithComponentId;
      let fifoStackOfComponentsPendingExecution: Array<string>;
      const componentsExecuted: Array<string> = [];

      if (runProps.isResume && resumeState) {
        storageMap.local.components = resumeState.componentReturnValues as {
          [x: string]: { returnValues: JSONObject };
        };
        fifoStackOfComponentsPendingExecution = [...resumeState.pendingStack];
        componentsExecuted.push(...resumeState.executedComponents);

        /*
         * What the steps before the Sleep marked sensitive is sensitive still
         * (#11476): carried again from the values the run kept, by each
         * step's own metadata.
         */
        for (const [componentId, kept] of Object.entries(
          storageMap.local.components,
        )) {
          this.sensitiveValues.carry(
            kept?.returnValues,
            runStack.stack[componentId]?.node.metadata?.returnValues,
          );
        }
      } else {
        fifoStackOfComponentsPendingExecution = [executeComponentId];

        /*
         * Pinned upstream step outputs: lets a builder test a single step
         * (e.g. step #4) using realistic return values captured from an
         * earlier run (e.g. step #3) or supplied directly as sample JSON.
         */
        if (
          runProps.pinnedStepOutputs &&
          typeof runProps.pinnedStepOutputs === "object"
        ) {
          const pinnedIds: Array<string> = [];

          for (const [pinnedComponentId, pinnedValues] of Object.entries(
            runProps.pinnedStepOutputs,
          )) {
            if (
              pinnedValues &&
              typeof pinnedValues === "object" &&
              !Array.isArray(pinnedValues)
            ) {
              storageMap.local.components[pinnedComponentId] = {
                returnValues: pinnedValues as JSONObject,
              };
              pinnedIds.push(pinnedComponentId);
            }
          }

          if (pinnedIds.length > 0) {
            this.log(
              `Using pinned upstream outputs for steps: ${pinnedIds.join(", ")}.`,
            );
          }
        }
      }

      const setDidErrorOut: VoidFunction = () => {
        didWorkflowErrorOut = true;
      };
      // make variable map

      while (fifoStackOfComponentsPendingExecution.length > 0) {
        if (this.getRemainingExecutionTimeInMs() <= 0) {
          throw new TimeoutException(
            "Workflow execution time was more than " +
              runProps.timeout +
              "ms and workflow timed-out.",
          );
        }

        /*
         * get component.
         * and remove that component from the stack.
         */
        executeComponentId = fifoStackOfComponentsPendingExecution.shift()!;

        if (componentsExecuted.includes(executeComponentId)) {
          throw new BadDataException(
            "Cyclic Workflow Detected. Cannot execute " +
              executeComponentId +
              " when it has already been executed.",
          );
        }

        componentsExecuted.push(executeComponentId);

        this.log("Executing Component: " + executeComponentId);

        const stackItem: RunStackItem | undefined =
          runStack.stack[executeComponentId];

        if (!stackItem) {
          throw new BadDataException(
            "Component with ID " + executeComponentId + " not found.",
          );
        }

        // A new step: nothing has been noticed about it yet.
        this.currentStepWarnings = [];

        /*
         * Make sure every OAuth 2.0 variable this step refers to holds a
         * token that has not expired, before its arguments are resolved. A
         * failure is recorded as this step's failure - it is the step that
         * could not run - rather than as an error nobody can place.
         */
        try {
          await this.refreshOAuthVariablesUsedByComponent({
            node: stackItem.node,
            storageMap: storageMap,
            variables: variables,
          });
        } catch (refreshError: unknown) {
          this.recordStep({
            node: stackItem.node,
            args: {},
            returnValues: {},
            port: null,
            startedAt: OneUptimeDate.getCurrentDate(),
            variables: variables,
            errorMessage:
              refreshError instanceof Exception
                ? refreshError.getMessage()
                : String(refreshError),
          });

          throw refreshError;
        }

        // now actually run this component.

        let args: JSONObject;

        try {
          args = this.getComponentArguments(storageMap, stackItem.node);
        } catch (argumentsError: unknown) {
          /*
           * An argument that cannot be read (JSON that does not parse) stops
           * the run before the component starts. That is still this step
           * failing, so the trace ends on it rather than on the step before,
           * which worked.
           */
          this.recordStep({
            node: stackItem.node,
            args: {},
            returnValues: {},
            port: null,
            startedAt: OneUptimeDate.getCurrentDate(),
            variables: variables,
            errorMessage:
              argumentsError instanceof Exception
                ? argumentsError.getMessage()
                : String(argumentsError),
          });

          throw argumentsError;
        }

        if (stackItem.node.componentType === ComponentType.Trigger) {
          // If this is the trigger. Then pass workflow argument to this component as args to execute.
          args = {
            ...args,
            ...runProps.arguments,
          };
        }

        this.log("Component Args:");
        this.log(
          this.sensitiveValues.redactCarriedValues(
            redactSensitiveComponentValuesForLogs(
              args,
              stackItem.node.metadata.arguments,
            ),
          ),
        );
        this.log("Component Logs: " + executeComponentId);

        /*
         * What the step received, kept as it was handed over. Components work
         * on their arguments in place - If / Else wraps its inputs in quotes,
         * the database steps parse their queries and add the project - so a
         * trace read from `args` after the run recorded the component's
         * working copy rather than its input. Every one of them replaces a
         * whole argument rather than editing inside one, so a shallow copy is
         * enough.
         */
        const receivedArgs: JSONObject = { ...args };

        const stepStartedAt: Date = OneUptimeDate.getCurrentDate();
        let result: RunReturnType;
        const isSimulatedDryRunStep: boolean =
          this.isDryRun &&
          RunWorkflow.isDryRunSideEffectComponent(stackItem.node);

        try {
          result = isSimulatedDryRunStep
            ? this.simulateDryRunComponent(args, stackItem.node)
            : await this.runComponent(args, stackItem.node, setDidErrorOut);
        } catch (stepError: unknown) {
          /*
           * Record the step that broke before letting the failure travel on.
           * Without this the trace stops at the last step that worked, which
           * is precisely the one nobody needs to look at.
           */
          this.recordStep({
            node: stackItem.node,
            args: receivedArgs,
            returnValues: {},
            port: null,
            startedAt: stepStartedAt,
            variables: variables,
            errorMessage:
              stepError instanceof Exception
                ? stepError.getMessage()
                : String(stepError),
          });

          throw stepError;
        }

        /*
         * A component can report failure by calling options.onError rather than
         * throwing, which is how the API components signal their error port.
         */
        this.recordStep({
          node: stackItem.node,
          args: receivedArgs,
          returnValues: result.returnValues,
          port: result.executePort || null,
          portReason: result.executePortReason,
          startedAt: stepStartedAt,
          variables: variables,
          errorMessage: didWorkflowErrorOut
            ? "The component reported an error."
            : undefined,
          isDryRunSimulated: isSimulatedDryRunStep,
        });

        /*
         * Check immediately after awaiting the component as well as before the
         * next iteration. This prevents a slow final component from being
         * marked successful after the workflow deadline has elapsed.
         */
        if (this.getRemainingExecutionTimeInMs() <= 0) {
          throw new TimeoutException(
            "Workflow execution time was more than " +
              runProps.timeout +
              "ms and workflow timed-out.",
          );
        }

        if (didWorkflowErrorOut) {
          throw new BadDataException("Workflow stopped because of an error");
        }

        this.log("Completed Execution Component: " + executeComponentId);
        this.log("Data Returned");
        this.log(
          this.sensitiveValues.redactCarriedValues(
            redactSensitiveComponentValuesForLogs(
              result.returnValues,
              stackItem.node.metadata.returnValues,
            ),
          ),
        );
        this.log("Executing Port: " + (result.executePort?.title || "<None>"));

        storageMap.local.components[stackItem.node.id] = {
          returnValues: result.returnValues,
        };

        // What it marked sensitive stays so in every step after it (#11476).
        this.sensitiveValues.carry(
          result.returnValues,
          stackItem.node.metadata.returnValues,
        );

        /*
         * Durable pause awaiting an external event (e.g. RequestApproval):
         * keep this step at the front of pendingStack and remove it from
         * executedComponents so resuming re-enters this component to inspect
         * the approval decision or timeout and branch dynamically.
         */
        if (
          result.reenterCurrentComponentOnResume &&
          result.suspendForMs &&
          result.suspendForMs > 0
        ) {
          const currentStepId: string = executeComponentId;
          const executedWithoutCurrent: Array<string> = [];
          for (const id of componentsExecuted) {
            if (id !== currentStepId) {
              executedWithoutCurrent.push(id);
            }
          }
          const pendingWithCurrentFirst: Array<string> = [currentStepId];
          for (const id of fifoStackOfComponentsPendingExecution) {
            if (id !== currentStepId) {
              pendingWithCurrentFirst.push(id);
            }
          }

          await this.suspendRun({
            runProps,
            variables,
            suspendForMs: result.suspendForMs,
            pendingStack: pendingWithCurrentFirst,
            executedComponents: executedWithoutCurrent,
            componentReturnValues: storageMap.local.components,
            jobIdDiscriminator: `reenter-${executedWithoutCurrent.length}-${Date.now()}`,
          });

          return "suspended";
        }

        const portToBeExecuted: Port | undefined = result.executePort;

        if (!portToBeExecuted) {
          break; // stop the workflow, the process has ended.
        }

        const nodesToBeExecuted: Array<string> | undefined =
          stackItem.outPorts[portToBeExecuted.id];

        /*
         * The step failed, and nothing in the workflow handles it: the run
         * fails (Types/Workflow/UnhandledStepFailure). What else is pending
         * still runs, as it did before.
         */
        if (
          isUnhandledStepFailure({
            portId: portToBeExecuted.id,
            connectedComponentIds: nodesToBeExecuted,
          })
        ) {
          this.unhandledStepFailures.push({
            componentId: stackItem.node.id,
            title: stackItem.node.metadata?.title || stackItem.node.metadataId,
          });
        }

        if (nodesToBeExecuted && nodesToBeExecuted.length > 0) {
          nodesToBeExecuted.forEach((item: string) => {
            // if its not in the stack, then add it to execution stack.
            if (!fifoStackOfComponentsPendingExecution.includes(item)) {
              fifoStackOfComponentsPendingExecution.push(item);
            }
          });
        }

        /*
         * Durable suspend: if the component asked to suspend (i.e. the Sleep
         * component), persist the remaining execution state and re-enqueue a
         * delayed job to resume once the duration elapses. We stop this run
         * here — a parked run consumes no worker. Only suspend when there is
         * actually downstream work to resume to.
         */
        if (
          result.suspendForMs &&
          result.suspendForMs > 0 &&
          fifoStackOfComponentsPendingExecution.length > 0
        ) {
          await this.suspendRun({
            runProps,
            variables,
            suspendForMs: result.suspendForMs,
            pendingStack: fifoStackOfComponentsPendingExecution,
            executedComponents: componentsExecuted,
            componentReturnValues: storageMap.local.components,
          });

          // The run will continue later via the delayed resume job.
          return "suspended";
        }
      }

      /*
       * A step that failed with nothing connected to its Error output fails
       * the run, said once, at the end of its log.
       */
      const hasUnhandledFailure: boolean =
        this.unhandledStepFailures.length > 0;

      if (hasUnhandledFailure) {
        this.log(getUnhandledStepFailureLogLine(this.unhandledStepFailures));
      }

      // collect logs and update status.
      this.cleanLogs(variables);
      // update workflow log.
      await WorkflowLogService.updateColumnsByIdWithoutHooks({
        id: runProps.workflowLogId,
        data: {
          workflowStatus: hasUnhandledFailure
            ? WorkflowStatus.Error
            : WorkflowStatus.Success,
          logs: this.formatLogsForPersistence(),
          stepTrace: this.stepTrace as any,
          completedAt: OneUptimeDate.getCurrentDate(),
          // Run finished — drop any leftover suspend state.
          resumeData: null!,
          resumeAt: null!,
        },
      });
      return hasUnhandledFailure ? "error" : "success";
    } catch (err: any) {
      logger.error(err, this.getLogAttributes());
      this.log(err.message || err.toString());

      const isTimeout: boolean = err instanceof TimeoutException;

      if (!runProps.workflowLogId) {
        return isTimeout ? "timeout" : "error";
      }

      this.recordRunFailure(err);
      this.cleanLogs(variables);

      if (isTimeout) {
        this.log("Workflow Timed out.");

        // update workflow log.
        await WorkflowLogService.updateColumnsByIdWithoutHooks({
          id: runProps.workflowLogId,
          data: {
            workflowStatus: WorkflowStatus.Timeout,
            logs: this.formatLogsForPersistence(),
            stepTrace: this.stepTrace as any,
            completedAt: OneUptimeDate.getCurrentDate(),
            resumeData: null!,
            resumeAt: null!,
          },
        });
        return "timeout";
      }

      // update workflow log.
      await WorkflowLogService.updateColumnsByIdWithoutHooks({
        id: runProps.workflowLogId,
        data: {
          workflowStatus: WorkflowStatus.Error,
          logs: this.formatLogsForPersistence(),
          stepTrace: this.stepTrace as any,
          completedAt: OneUptimeDate.getCurrentDate(),
          resumeData: null!,
          resumeAt: null!,
        },
      });
      return "error";
    }
  }

  /**
   * Persist the current execution state and schedule a delayed job to resume
   * this run after `suspendForMs`. Marks the run as Waiting. The run stops
   * after this returns and consumes no worker until the resume job fires.
   */
  private async suspendRun(params: {
    runProps: RunProps;
    variables: Array<WorkflowVariable>;
    suspendForMs: number;
    pendingStack: Array<string>;
    executedComponents: Array<string>;
    componentReturnValues: {
      [x: string]: { returnValues: JSONObject };
    };
    jobIdDiscriminator?: string | undefined;
  }): Promise<void> {
    const workflowLogId: ObjectID = params.runProps.workflowLogId!;

    const resumeAt: Date = OneUptimeDate.addRemoveSeconds(
      OneUptimeDate.getCurrentDate(),
      Math.ceil(params.suspendForMs / 1000),
    );

    this.log(
      "Workflow suspended for " +
        params.suspendForMs +
        "ms. It will resume automatically.",
    );

    /*
     * The Steps view of a sleeping run says when it carries on, and that the
     * steps after the Sleep have not run yet rather than not at all.
     */
    this.stepTrace = {
      ...this.stepTrace,
      resumesAt: resumeAt.toISOString(),
    };

    // Scrub secrets from logs before persisting.
    this.cleanLogs(params.variables);

    /*
     * Asserted through `unknown` to avoid TS structurally walking the nested
     * component-return-values shape against the recursive JSONObject/JSONValue
     * type (which trips the instantiation-depth limit). The shape is fully
     * JSON-serializable, so the runtime value is a valid JSONObject.
     */
    const resumeData: JSONObject = {
      pendingStack: params.pendingStack,
      executedComponents: params.executedComponents,
      componentReturnValues: params.componentReturnValues,
      unhandledStepFailures: this.unhandledStepFailures,
    } as unknown as JSONObject;

    assertResumeDataWithinLimit(resumeData);

    await WorkflowLogService.updateColumnsByIdWithoutHooks({
      id: workflowLogId,
      data: {
        workflowStatus: WorkflowStatus.Waiting,
        logs: this.formatLogsForPersistence(),
        /*
         * Written on suspend as well as on completion: a parked run should be
         * readable while it waits, and the steps it already took are exactly
         * what someone checking on it wants to see.
         */
        stepTrace: this.stepTrace as any,
        resumeAt: resumeAt,
        /*
         * Cast keeps TS from deeply re-instantiating the recursive JSONObject
         * type through updateOneById's generic (trips the depth limit). The
         * value is a validated JSONObject built just above.
         */
        resumeData: resumeData as any,
      },
    });

    await QueueWorkflow.addResumeJobToQueue({
      workflowId: params.runProps.workflowId,
      workflowLogId: workflowLogId,
      delayInMs: params.suspendForMs,
      /*
       * executedComponents length strictly increases per suspension within a
       * run, giving a unique resume job id that won't collide with the
       * currently-running job (whose id is the bare workflowLogId).
       */
      jobIdDiscriminator:
        params.jobIdDiscriminator ||
        params.executedComponents.length.toString(),
    });
  }

  /*
   * Put the reason a run stopped on the trace itself, unless a step's entry
   * already carries it. Called before cleanLogs, which redacts it with the
   * rest of the trace.
   */
  private recordRunFailure(err: unknown): void {
    if (this.isRunFailureOnAStep) {
      return;
    }

    const message: string =
      err instanceof Error ? err.message : String(err || "");

    if (!message) {
      return;
    }

    this.stepTrace = {
      ...this.stepTrace,
      runErrorMessage: truncateTraceValue(message) as string,
    };
  }

  public cleanLogs(variables: Array<WorkflowVariable>): void {
    // The variables' secrets, and what the run's steps marked sensitive.
    const secrets: Array<string> = this.getRedactions(variables);

    this.logs = this.logs.map((log: string) => {
      return redactSecretsFromString(log, secrets);
    });

    /*
     * This second pass protects traces restored from a suspended run and any
     * future recording path that bypasses recordStep. It runs immediately
     * before every normal trace persistence point.
     */
    this.stepTrace = redactWorkflowStepTrace(this.stepTrace, secrets);
  }

  /**
   * Add one step to the run's trace.
   *
   * Redaction goes through exactly the same helper the text log uses, so a
   * value hidden in `logs` cannot reappear here — the trace is readable by
   * anyone who can read the log, and these are the same secrets.
   *
   * Besides the values, the entry carries what the Steps view needs to read on
   * its own: the port taken by name and the steps it is wired to, the names
   * of the arguments and return values in order, the {{...}} each argument was
   * configured with, and the warnings gathered while the step was prepared.
   */
  private recordStep(params: {
    node: NodeDataProp;
    args: JSONObject;
    returnValues: JSONObject;
    port: Port | null;
    // Why the step took that port, when it says (a Switch / Case).
    portReason?: string | undefined;
    startedAt: Date;
    variables: Array<WorkflowVariable>;
    errorMessage?: string | undefined;
    isDryRunSimulated?: boolean | undefined;
  }): void {
    const completedAt: Date = OneUptimeDate.getCurrentDate();
    // The variables' secrets, and what earlier steps marked sensitive (#11476).
    const secrets: Array<string> = this.getRedactions(params.variables);

    // What the log may show of the returned values, before any is cut short.
    const loggableReturnValues: JSONObject = redactSecretValues(
      this.sensitiveValues.redactCarriedValues(
        redactSensitiveComponentValuesForLogs(
          params.returnValues,
          params.node.metadata?.returnValues || [],
        ),
      ),
      secrets,
    ) as JSONObject;

    /*
     * Leaving by the error port is a failure, whether or not anything was
     * thrown.
     *
     * A component that hits a real error and wants the graph's Error branch to
     * run catches it, logs it and returns { executePort: errorPort } without
     * calling options.onError — every database component does this
     * (FindOneBaseModel and friends), as does API/Get. So errorMessage was
     * undefined for exactly the failures a builder most needs to find, and the
     * trace recorded them green, collapsed under a check mark.
     */
    const failed: boolean = Boolean(
      params.errorMessage || params.port?.id === "error",
    );

    /*
     * Every caller that passes a message stops the run straight after, so a
     * message here means the run's failure has a step to show it on.
     */
    if (params.errorMessage) {
      this.isRunFailureOnAStep = true;
    }

    const entry: WorkflowStepTraceEntry = {
      componentId: params.node.id,
      metadataId: params.node.metadataId,
      title: params.node.metadata?.title || params.node.metadataId,
      status: failed ? WorkflowStepStatus.Error : WorkflowStepStatus.Success,
      startedAt: params.startedAt.toISOString(),
      completedAt: completedAt.toISOString(),
      durationInMs: completedAt.getTime() - params.startedAt.getTime(),
      argumentValues: truncateTraceValues(
        redactSecretValues(
          this.sensitiveValues.redactCarriedValues(
            redactSensitiveComponentValuesForLogs(
              params.args,
              params.node.metadata?.arguments || [],
            ),
          ),
          secrets,
        ) as JSONObject,
      ),
      returnValues: truncateTraceValues(loggableReturnValues),
      executedPort: params.port?.id || null,
      errorMessage: params.errorMessage
        ? redactSecretsFromString(params.errorMessage, secrets)
        : undefined,
      argumentNames: this.getFieldNames(params.node.metadata?.arguments),
      returnValueNames: this.getFieldNames(params.node.metadata?.returnValues),
      ...(params.isDryRunSimulated ? { isDryRunSimulated: true } : {}),
    };

    if (params.port?.id) {
      entry.executedPortTitle = params.port.title || params.port.id;

      if (params.port.description) {
        entry.executedPortDescription = params.port.description;
      }

      /*
       * A Switch / Case names each case's output after the case: the
       * person's own words, which the Steps view shows as written.
       */
      if (
        isOutPortFromSettings({
          metadata: params.node.metadata,
          portId: params.port.id,
        })
      ) {
        entry.executedPortTitleIsFromSettings = true;
      }

      if (params.portReason) {
        entry.executedPortReason = truncateTraceValue(
          redactSecretsFromString(String(params.portReason), secrets),
        ) as string;
      }

      entry.nextSteps = this.getStepsWiredToPort(
        params.node.id,
        params.port.id,
      );
    }

    /*
     * A value too big to keep whole is kept above as cut-off text. Its
     * cut-down copy keeps the shape, so the builder can still suggest the
     * fields inside it - the keys of a large webhook body, say.
     */
    const returnValueSamples: JSONObject =
      sampleTraceValues(loggableReturnValues);

    if (Object.keys(returnValueSamples).length > 0) {
      entry.returnValueSamples = returnValueSamples;
    }

    const argumentTemplates: JSONObject = this.getArgumentTemplates(
      params.node,
    );

    if (Object.keys(argumentTemplates).length > 0) {
      entry.argumentTemplates = truncateTraceValues(
        redactSecretValues(argumentTemplates, secrets) as JSONObject,
      );
    }

    if (this.currentStepWarnings.length > 0) {
      entry.warnings = this.currentStepWarnings.map(
        (warning: WorkflowStepTraceWarning): WorkflowStepTraceWarning => {
          return redactTraceWarning(warning, secrets);
        },
      );
    }

    // The next step starts with nothing noticed about it.
    this.currentStepWarnings = [];

    this.stepTrace = appendTraceStep(this.stepTrace, entry);
  }

  /*
   * The ids and names of a component's arguments or return values, in the
   * order its metadata lists them.
   */
  private getFieldNames(
    fields: Array<Argument> | Array<ReturnValue> | undefined,
  ): Array<WorkflowStepTraceFieldName> {
    return (fields || []).map(
      (field: Argument | ReturnValue): WorkflowStepTraceFieldName => {
        return { id: field.id, name: field.name || field.id };
      },
    );
  }

  /**
   * The steps a component's port is wired to on the canvas, in the order the
   * graph connects them - read from the graph as drawn, so a test of a single
   * step still names what would have run after it.
   */
  public getStepsWiredToPort(
    componentId: string,
    portId: string,
  ): Array<WorkflowStepTraceNextStep> {
    const stack: Dictionary<RunStackItem> = this.graphRunStack?.stack || {};
    const connected: Array<string> = stack[componentId]?.outPorts[portId] || [];

    return Array.from(new Set(connected)).map(
      (nextComponentId: string): WorkflowStepTraceNextStep => {
        const nextNode: NodeDataProp | undefined = stack[nextComponentId]?.node;

        return {
          componentId: nextComponentId,
          title:
            nextNode?.metadata?.title ||
            nextNode?.metadataId ||
            nextComponentId,
        };
      },
    );
  }

  /**
   * Each argument as it was configured, for the arguments that refer to
   * another step or a variable: the value a reader wants to see next to what
   * it resolved to.
   *
   * A sensitive argument is left out whatever it holds. Its configured value
   * may be a literal secret with a reference beside it, and the trace must not
   * show what the log hides.
   */
  public getArgumentTemplates(node: NodeDataProp): JSONObject {
    const templates: JSONObject = {};

    for (const argument of node.metadata?.arguments || []) {
      if (argument.isSensitive) {
        continue;
      }

      const configured: JSONValue | undefined = node.arguments?.[argument.id];

      if (configured === undefined || configured === null) {
        continue;
      }

      let text: string = "";

      if (typeof configured === "string") {
        text = configured;
      } else if (typeof configured === "object") {
        try {
          text = JSON.stringify(configured);
        } catch {
          continue;
        }
      }

      if (parseTemplateExpressions(text).length === 0) {
        continue;
      }

      templates[argument.id] = configured;
    }

    return templates;
  }

  /**
   * Note in the run log every {{...}} reference that went in and came back out
   * unchanged, and keep the same note for the step's trace entry.
   *
   * VMAPI.replaceValueInPlace skips a reference it cannot resolve and leaves
   * the literal text in place, so a mistyped path — {{local.componets.x}} for
   * {{local.components.x}} — ships "{{local.componets.x}}" as the value and the
   * run still reports Success. Whoever reads the log afterwards has no way to
   * tell that from a value that was genuinely meant to be that text. This says
   * so out loud.
   *
   * Compares against the input rather than just scanning the output, so a
   * resolved value that happens to contain braces of its own is not reported.
   */
  private logUnresolvedReferences(params: {
    argument: Argument;
    before: JSONValue;
    after: JSONValue;
    storageMap: StorageMap;
  }): void {
    /*
     * A setting kept as a list or an object - a Switch / Case's cases, a
     * request's headers - is compared as its JSON, where a {{...}} stands as
     * it was written: it holds no character JSON would escape.
     */
    const before: string | null = this.getTextForReferenceCheck(params.before);
    const after: string | null = this.getTextForReferenceCheck(params.after);

    if (before === null || after === null) {
      return;
    }

    const unresolved: Array<string> = parseTemplateExpressions(before)
      .filter((expression: TemplateExpression) => {
        return (
          expression.kind === TemplateExpressionKind.Reference &&
          after.includes(expression.raw)
        );
      })
      .map((expression: TemplateExpression) => {
        return expression.raw;
      });

    if (unresolved.length === 0) {
      return;
    }

    const distinct: Array<string> = Array.from(new Set(unresolved));

    /*
     * The step id and the return value name are right when it is a field of a
     * record that is not there, which the warning can say exactly.
     */
    const whatToDo: Array<string> = distinct.flatMap((raw: string) => {
      const reading: RecordFieldReading | null = this.readFieldOfRecord(
        params.storageMap,
        raw.slice(2, -2).trim(),
      );

      return reading ? [whatToDoAboutRecordField(reading)] : [];
    });

    const warningMessage: string = `${distinct.join(", ")} in "${
      params.argument.name
    }" did not resolve to anything and was left as literal text. ${
      whatToDo.length > 0
        ? Array.from(new Set(whatToDo)).join(" ")
        : "Check the step id and the return value name."
    }`;

    this.logStepWarning(
      {
        message: warningMessage,
        argumentId: params.argument.id,
        unresolvedReferences: distinct,
      },
      "Warning: ",
    );

    if (this.failOnUnresolvedReferences) {
      throw new BadDataException(warningMessage);
    }
  }

  /*
   * What a reference reads of an earlier step's record, when it reads one. The
   * steps are the graph as drawn, so a run narrowed to one step still knows them.
   */
  private readFieldOfRecord(
    storageMap: StorageMap,
    path: string,
  ): RecordFieldReading | null {
    return readRecordField({
      path: path,
      getStep: (componentId: string): NodeDataProp | undefined => {
        return this.graphRunStack?.stack[componentId]?.node;
      },
      storageMap: storageMap as unknown as JSONObject,
    });
  }

  /*
   * Say what became of the references that came through empty (EmptyValues).
   * A field the step does not pass on is a mistake in the workflow, which a
   * warning on the step says how to fix. Anything else is the record having
   * nothing there, which is nothing to warn about on every run: the full log
   * says so for whoever wonders why a message has a gap in it.
   */
  private logEmptyReferences(params: {
    argument: Argument;
    paths: Array<string>;
    storageMap: StorageMap;
  }): void {
    for (const path of Array.from(new Set(params.paths))) {
      const reference: string = `{{${path}}}`;
      const reading: RecordFieldReading | null = this.readFieldOfRecord(
        params.storageMap,
        path,
      );

      if (reading?.kind === RecordFieldReadingKind.NotPassedOn) {
        this.logStepWarning(
          {
            message: `${reference} in "${params.argument.name}" came through empty: ${whatToDoAboutRecordField(reading)}`,
            argumentId: params.argument.id,
            unresolvedReferences: [reference],
          },
          "Warning: ",
        );
        continue;
      }

      this.log(
        `${reference} in "${params.argument.name}" has no value in this run, so it came through empty.`,
      );
    }
  }

  // A setting's value as text to look for {{...}} in, or null for neither.
  private getTextForReferenceCheck(value: JSONValue): string | null {
    if (typeof value === "string") {
      return value;
    }

    if (value && typeof value === "object") {
      try {
        return JSON.stringify(value);
      } catch {
        return null;
      }
    }

    return null;
  }

  /*
   * A warning about the step being prepared: written to the run log as it
   * happens, in the same words as before, and kept for the step's trace entry
   * so the Steps view can show it on the step rather than only in the full
   * log. The trace keeps the sentence without the log's "Warning:" label,
   * since the view marks it as a warning already.
   */
  private logStepWarning(
    warning: WorkflowStepTraceWarning,
    logPrefix: string = "",
  ): void {
    this.log(logPrefix + warning.message);
    this.currentStepWarnings.push(warning);
  }

  /**
   * Refresh, right before a step runs, every OAuth 2.0 variable the step
   * refers to whose access token will not do - so the token a component
   * receives has not expired, however long the variable sat unused and however
   * long this run has been going.
   *
   * Only variables the step's arguments actually name are considered. A
   * project can have OAuth variables for a dozen systems; a run that never
   * touches one must not fetch its token, and must not fail because that
   * system's identity provider is down.
   *
   * When a refresh fails but the cached token has not actually expired yet (it
   * is inside the refresh margin), the step goes ahead with the cached token and
   * the log says so: failing a run that still holds a working token would be
   * worse than the failure being reported. Otherwise the step fails with the
   * reason, which WorkflowVariableOAuthToken has also written to the variable
   * for the dashboard to show.
   */
  public async refreshOAuthVariablesUsedByComponent(data: {
    node: NodeDataProp;
    storageMap: StorageMap;
    variables: Array<WorkflowVariable>;
  }): Promise<void> {
    const oauthVariables: Array<WorkflowVariable> = data.variables.filter(
      (variable: WorkflowVariable) => {
        return isOAuth2WorkflowVariable(variable.variableType) && variable.id;
      },
    );

    if (oauthVariables.length === 0) {
      return;
    }

    for (const reference of this.getVariableReferencesOfComponent(data.node)) {
      /*
       * A workflow that runs as more than Default reads no global variable
       * (withholdGlobalVariables), so it refreshes none either: the token
       * would land in the map it was kept out of.
       */
      if (
        reference.scope === WorkflowVariableScope.Global &&
        WorkflowPrincipal.isRaised(this.runAs.runAs)
      ) {
        continue;
      }

      const variable: WorkflowVariable | undefined = findVariableForReference(
        oauthVariables,
        reference,
      );

      if (!variable) {
        continue;
      }

      if (
        isOAuth2AccessTokenUsable({
          state: {
            hasAccessToken: Boolean(variable.oauthAccessToken),
            accessTokenExpiresAt: variable.oauthAccessTokenExpiresAt,
            lastRefreshedAt: variable.oauthLastRefreshedAt,
          },
          now: new Date(),
          acceptTokenRefreshedAtOrAfter: this.runStartedAt,
        })
      ) {
        continue;
      }

      const label: string = `{{${reference.scope}.variables.${reference.name}}}`;
      const previousAccessToken: string | undefined = variable.oauthAccessToken;

      let token: WorkflowVariableAccessToken;

      try {
        token = await WorkflowVariableOAuthToken.getAccessToken({
          variableId: variable.id!,
          acceptTokenRefreshedAtOrAfter: this.runStartedAt,
          timeoutInMs: Math.max(
            1000,
            Math.min(
              OAUTH2_TOKEN_REQUEST_TIMEOUT_IN_MS,
              this.getRemainingExecutionTimeInMs(),
            ),
          ),
        });
      } catch (err: unknown) {
        const reason: string =
          err instanceof Exception
            ? err.getMessage()
            : err instanceof Error
              ? err.message
              : String(err);

        const cachedExpiresAt: Date | null = toDateOrNull(
          variable.oauthAccessTokenExpiresAt,
        );

        if (
          variable.oauthAccessToken &&
          cachedExpiresAt &&
          cachedExpiresAt.getTime() > Date.now()
        ) {
          this.logStepWarning({
            message: `Could not refresh the OAuth 2.0 access token for ${label}: ${reason} Using the cached token, which expires at ${cachedExpiresAt.toISOString()}.`,
          });
          continue;
        }

        throw new BadDataException(
          `Could not get an OAuth 2.0 access token for ${label}: ${reason}`,
        );
      }

      /*
       * Keep the token this run held before as a redaction target: an earlier
       * step may already have logged it, and the variable is about to hold the
       * new one instead.
       */
      if (previousAccessToken && previousAccessToken !== token.accessToken) {
        const previous: WorkflowVariable = new WorkflowVariable();
        previous.variableType = WorkflowVariableType.OAuth2;
        previous.oauthAccessToken = previousAccessToken;
        data.variables.push(previous);
      }

      variable.oauthAccessToken = token.accessToken;
      variable.oauthAccessTokenExpiresAt = token.expiresAt as Date;
      variable.oauthLastRefreshedAt = token.refreshedAt as Date;

      if (reference.scope === WorkflowVariableScope.Local) {
        data.storageMap.local.variables[reference.name] = token.accessToken;
      } else {
        data.storageMap.global.variables[reference.name] = token.accessToken;
      }

      if (token.didRefresh) {
        this.log(
          `Fetched a new OAuth 2.0 access token for ${label}${
            token.expiresAt
              ? `, valid until ${token.expiresAt.toISOString()}.`
              : ". The identity provider did not say when it expires, so a new one is fetched on every run."
          }`,
        );
      } else {
        this.log(
          `Using the OAuth 2.0 access token for ${label} that another run fetched moments ago.`,
        );
      }
    }
  }

  /**
   * Every variable reference in the arguments this component will receive -
   * the same arguments getComponentArguments resolves.
   */
  public getVariableReferencesOfComponent(
    component: NodeDataProp,
  ): Array<WorkflowVariableReference> {
    const references: Array<WorkflowVariableReference> = [];
    const seen: Set<string> = new Set();

    for (const argument of component.metadata?.arguments || []) {
      const value: JSONValue | undefined = component.arguments?.[argument.id];

      for (const reference of getWorkflowVariableReferences(value)) {
        const key: string = `${reference.scope}:${reference.name}`;

        if (!seen.has(key)) {
          seen.add(key);
          references.push(reference);
        }
      }
    }

    return references;
  }

  public getComponentArguments(
    storageMap: StorageMap,
    component: NodeDataProp,
  ): JSONObject {
    // pick arguments from storage map.
    const argumentObj: JSONObject = {};

    for (const argument of component.metadata.arguments) {
      if (!component.arguments) {
        component.arguments = {};
      }

      if (!component.arguments[argument.id]) {
        continue;
      }

      let argumentContent: JSONValue | undefined =
        component.arguments[argument.id];

      if (!argumentContent) {
        continue;
      }

      const contentBeforeSubstitution: JSONValue = argumentContent;

      /*
       * Parsed as JSON below, so substituted as JSON: a value inside a string
       * is escaped, and one on its own is the value itself. Query and Select
       * used to take every value raw, so a quote in a matched title broke
       * the query or rewrote it.
       */
      const isJSONDocument: boolean =
        argument.type === ComponentInputType.JSON ||
        argument.type === ComponentInputType.Query ||
        argument.type === ComponentInputType.Select;

      /*
       * A value with nothing in it comes through empty where that is safe: a
       * message, not an ID a database step reads or writes (EmptyValues).
       */
      const emptyReferencePaths: Array<string> = [];

      argumentContent = VMAPI.replaceValueInPlace(
        storageMap as any,
        argumentContent as string,
        isJSONDocument,
        takesEmptyValues({ metadata: component.metadata, argument: argument })
          ? {
              isEmptyPath: (path: string): boolean => {
                return isEmptyRecordField(
                  this.readFieldOfRecord(storageMap, path),
                );
              },
              onEmptyValue: (path: string): void => {
                emptyReferencePaths.push(path);
              },
            }
          : undefined,
      );

      this.logUnresolvedReferences({
        argument: argument,
        before: contentBeforeSubstitution,
        after: argumentContent,
        storageMap: storageMap,
      });

      this.logEmptyReferences({
        argument: argument,
        paths: emptyReferencePaths,
        storageMap: storageMap,
      });

      if (typeof argumentContent === "string" && isJSONDocument) {
        try {
          argumentContent = JSON.parse(argumentContent);
        } catch (err: any) {
          if (argument.isSensitive) {
            throw new BadDataException(
              "Invalid JSON provided for sensitive argument " +
                argument.id +
                ". The value has been redacted.",
            );
          }

          throw new BadDataException(
            "Invalid JSON provided for argument " +
              argument.id +
              ". JSON parse error: " +
              err.message +
              ". JSON: " +
              argumentContent,
          );
        }
      }

      argumentObj[argument.id] = argumentContent;
    }

    return argumentObj;
  }

  public async runComponent(
    args: JSONObject,
    node: NodeDataProp,
    onError: VoidFunction,
  ): Promise<RunReturnType> {
    const componentId: string = node.metadata?.id || "unknown";
    const startNs: bigint = process.hrtime.bigint();
    let componentErrored: boolean = false;

    const trackedOnError: VoidFunction = (): void => {
      componentErrored = true;
      onError();
    };

    return Telemetry.startActiveSpan<Promise<RunReturnType>>({
      name: `Workflow.component ${componentId}`,
      options: {
        attributes: {
          "workflow.component.id": componentId,
        },
      },
      fn: async (span: Span): Promise<RunReturnType> => {
        try {
          const result: RunReturnType = await this.executeComponent(
            args,
            node,
            trackedOnError,
          );
          const outcome: "success" | "error" = componentErrored
            ? "error"
            : "success";
          RunWorkflow.recordWorkflowComponentMetric({
            componentId,
            outcome,
            startNs,
          });
          span.setStatus({
            code: componentErrored ? SpanStatusCode.ERROR : SpanStatusCode.OK,
          });
          return result;
        } catch (err) {
          RunWorkflow.recordWorkflowComponentMetric({
            componentId,
            outcome: "error",
            startNs,
          });
          Telemetry.recordExceptionOnSpan({ span, exception: err });
          throw err;
        } finally {
          Telemetry.endSpan(span);
        }
      },
    });
  }

  private async executeComponent(
    args: JSONObject,
    node: NodeDataProp,
    onError: VoidFunction,
  ): Promise<RunReturnType> {
    // takes in args and returns values.
    const ComponentCode: ComponentCode | undefined =
      Components[node.metadata.id];

    if (ComponentCode) {
      const instance: ComponentCode = ComponentCode;
      const callingProjectId: ObjectID = this.projectId!;
      return await instance.run(args, {
        log: (data: string | JSONObject | JSONArray | Error | JSONValue) => {
          this.log(data);
        },
        // What the canvas shows: a Switch / Case names its outputs from it.
        configuredArguments: node.arguments || {},
        workflowId: this.workflowId!,
        workflowName: this.workflowName || undefined,
        nodeId: node.id,
        isResume: this.isResumeRun,
        // What the steps act as (#9695), as resolved when the run started.
        runAs: this.runAs,
        workflowLogId: this.workflowLogId!,
        projectId: callingProjectId,
        getRemainingExecutionTimeInMs: (): number => {
          return this.getRemainingExecutionTimeInMs();
        },
        onError: (exception: Exception) => {
          this.log(exception);
          onError();
          return exception;
        },
        executeWorkflow: async (child: ExecuteChildWorkflow): Promise<void> => {
          const callingWorkflowIdStr: string = this.workflowId!.toString();
          const childWorkflowIdStr: string = child.workflowId.toString();

          /*
           * Build the chain that the child run will see: everything that led
           * to THIS run, plus this run itself.
           */
          const newChain: Array<string> = [
            ...this.callChain,
            callingWorkflowIdStr,
          ];

          /*
           * Cycle detection across workflow boundaries.
           * e.g. A -> B -> A, or A -> B -> C -> A.
           */
          if (newChain.includes(childWorkflowIdStr)) {
            throw new BadDataException(
              "Workflow cycle detected: " +
                [...newChain, childWorkflowIdStr].join(" -> ") +
                ". Refusing to enqueue to prevent infinite recursion.",
            );
          }

          // Depth cap — catches non-cyclic but pathologically deep chains.
          if (newChain.length >= MAX_WORKFLOW_CALL_DEPTH) {
            throw new BadDataException(
              "Workflow call depth exceeded (max " +
                MAX_WORKFLOW_CALL_DEPTH +
                "). Chain: " +
                newChain.join(" -> "),
            );
          }

          /*
           * Enforce that child workflow belongs to the same project as the
           * calling workflow. This prevents cross-project triggering.
           */
          const targetWorkflow: Workflow | null =
            await WorkflowService.findOneById({
              id: child.workflowId,
              select: {
                projectId: true,
                isEnabled: true,
                isArchived: true,
                name: true,
                runAs: true,
                runAsCustomRoleId: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (!targetWorkflow) {
            throw new BadDataException(
              "Target workflow not found: " + child.workflowId.toString(),
            );
          }

          if (
            !targetWorkflow.projectId ||
            targetWorkflow.projectId.toString() !== callingProjectId.toString()
          ) {
            throw new BadDataException(
              "Target workflow does not belong to this project.",
            );
          }

          /*
           * QueueWorkflow refuses a workflow that is archived or turned off
           * too, but in words written for the workflow being run: "This
           * workflow is archived" / "turned off". In this run's log that
           * reads as the workflow doing the calling, which is plainly
           * running. Name the one it called instead. Checked after the
           * project, so a workflow in another project is never named.
           * Archived first, as QueueWorkflow does: turning an archived
           * workflow on would not make it run.
           */
          if (targetWorkflow.isArchived) {
            throw new BadDataException(
              getChildWorkflowArchivedMessage({
                workflowId: child.workflowId.toString(),
                workflowName: targetWorkflow.name,
              }),
            );
          }

          if (!targetWorkflow.isEnabled) {
            throw new BadDataException(
              getChildWorkflowTurnedOffMessage({
                workflowId: child.workflowId.toString(),
                workflowName: targetWorkflow.name,
              }),
            );
          }

          /*
           * A workflow that runs as more than Default is started by another
           * only if the other's own permissions include it (#9695): whoever
           * may change this workflow decides what the other is started
           * with, and holds only this workflow's permissions.
           */
          await WorkflowRunAsAuthority.assertMayStart({
            projectId: callingProjectId,
            parent: this.runAs,
            child: {
              runAs: targetWorkflow.runAs,
              customRoleId: targetWorkflow.runAsCustomRoleId,
            },
            childName: targetWorkflow.name,
          });

          await QueueWorkflow.addWorkflowToQueue({
            workflowId: child.workflowId,
            returnValues: child.returnValues,
            callChain: newChain,
          });
        },
      });
    }

    throw new BadDataException("Component " + node.metadata.id + " not found");
  }

  /*
   * A run that acts as more than Default reads none of the project's global
   * variables (#9695): its storage map is left with the workflow's own.
   * A run that acts as Default reads them all, as it always did.
   */
  public static withholdGlobalVariables(data: {
    runAs: WorkflowRunAsGrant;
    storageMap: StorageMap;
  }): void {
    if (!WorkflowPrincipal.isRaised(data.runAs.runAs)) {
      return;
    }

    data.storageMap.global.variables = {};
  }

  /*
   * What this run acts as, on its row (WorkflowLog.runAs and the columns
   * beside it), and - for a run that acts as more than Default - said in
   * its log as it starts, with whose permissions: a person's, or a project
   * API key's, by its name now (#9765). Every run says it; a run as Default
   * leaves its log as it always was.
   */
  private async recordStartupAndRunAs(params: {
    workflowLogId: ObjectID;
    isResume: boolean;
    createdRunLogNow: boolean;
  }): Promise<void> {
    const isGivenByApiKey: boolean = Boolean(this.runAs.givenByApiKeyId);
    const isRaised: boolean = WorkflowPrincipal.isRaised(this.runAs.runAs);

    if (isRaised) {
      this.log(
        getWorkflowRunAsRunLogLine({
          choice: {
            runAs: this.runAs.runAs,
            customRoleName: this.runAs.customRoleName,
          },
          giverName: this.runAs.givenByName || "",
          isGivenByApiKey: isGivenByApiKey,
        }),
      );
    }

    if (params.createdRunLogNow && !isRaised) {
      // Newly inserted scheduled log already has Running, startedAt, and Default runAs.
      return;
    }

    const updateData: Record<string, unknown> = {
      runAs: this.runAs.runAs,
      runAsCustomRoleName: this.runAs.customRoleName || null,
      runAsGivenByUserId: isGivenByApiKey
        ? null
        : this.runAs.givenByUserId || null,
      runAsGivenByApiKeyId: this.runAs.givenByApiKeyId || null,
      runAsGivenByApiKeyName: isGivenByApiKey
        ? this.runAs.givenByName || null
        : null,
    };

    if (!params.createdRunLogNow) {
      updateData["workflowStatus"] = WorkflowStatus.Running;
      // Preserve the original start time across suspend/resume cycles.
      if (!params.isResume) {
        updateData["startedAt"] = OneUptimeDate.getCurrentDate();
      }
    }

    await WorkflowLogService.updateColumnsByIdWithoutHooks({
      id: params.workflowLogId,
      data: updateData as any,
    });
  }

  private formatLogsForPersistence(): string {
    return capWorkflowLogsText(this.logs.join("\n"));
  }

  public async getVariables(
    projectId: ObjectID,
    workflowId: ObjectID,
  ): Promise<{ storageMap: StorageMap; variables: Array<WorkflowVariable> }> {
    /*
     * The OAuth columns are what refreshOAuthVariablesUsedByComponent needs to
     * decide whether a cached access token can be used as it is; workflowId is
     * how it tells a local variable from a global one of the same name. The
     * OAuth credentials are deliberately not read here - only
     * WorkflowVariableOAuthToken touches them, and only when it refreshes.
     */
    const select: Select<WorkflowVariable> = {
      _id: true,
      name: true,
      content: true,
      isSecret: true,
      workflowId: true,
      variableType: true,
      oauthAccessToken: true,
      oauthAccessTokenExpiresAt: true,
      oauthLastRefreshedAt: true,
    };

    /// get local and global variables.
    const localVariables: Array<WorkflowVariable> =
      await WorkflowVariableService.findBy({
        query: {
          workflowId: workflowId,
        },
        select: select,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const globalVariables: Array<WorkflowVariable> =
      await WorkflowVariableService.findBy({
        query: {
          workflowId: QueryHelper.isNull(),
          projectId: projectId,
        },
        select: select,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const newStorageMap: StorageMap = {
      local: {
        variables: {},
        components: {},
      },
      global: {
        variables: {},
      },
    };

    for (const variable of localVariables) {
      newStorageMap.local.variables[variable.name as string] =
        getWorkflowVariableValue(variable);
    }

    for (const variable of globalVariables) {
      newStorageMap.global.variables[variable.name as string] =
        getWorkflowVariableValue(variable);
    }

    /*
     * Shared project global variables across Workflows and Runbooks: any
     * project-global RunbookVariable whose name is not already defined in
     * WorkflowVariable is also exposed under {{global.variables.NAME}}, and
     * secret values are included in the returned variables list so secret
     * redaction always scrubs them from workflow logs and traces.
     */
    const sharedRunbookVariables: Array<WorkflowVariable> = [];

    try {
      const globalRunbookVariables: Array<RunbookVariable> =
        await RunbookVariableService.findBy({
          query: {
            runbookId: QueryHelper.isNull(),
            projectId: projectId,
          },
          select: {
            _id: true,
            name: true,
            isSecret: true,
            value: true,
            secretValue: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });

      for (const runbookVariable of globalRunbookVariables || []) {
        const variableName: string = runbookVariable.name || "";

        if (
          !variableName ||
          Object.prototype.hasOwnProperty.call(
            newStorageMap.global.variables,
            variableName,
          )
        ) {
          continue;
        }

        const isSecret: boolean =
          toStoredBoolean(runbookVariable.isSecret) === true;
        const resolvedValue: string = isSecret
          ? runbookVariable.secretValue || ""
          : runbookVariable.value || "";

        newStorageMap.global.variables[variableName] = resolvedValue;

        const syntheticVariable: WorkflowVariable = new WorkflowVariable();
        syntheticVariable.name = variableName;
        syntheticVariable.isSecret = isSecret;
        syntheticVariable.content = resolvedValue;
        sharedRunbookVariables.push(syntheticVariable);
      }
    } catch {
      // Do not block workflow execution if shared RunbookVariable lookup is unavailable.
    }

    return {
      storageMap: newStorageMap,
      variables: [
        ...localVariables,
        ...globalVariables,
        ...sharedRunbookVariables,
      ],
    };
  }

  /*
   * Everything taken out of what the run writes down: the secrets of its
   * variables (those given, or the run's own once read) and the values its
   * steps marked sensitive so far. Longest first (getSecretValuesForRedaction).
   */
  private getRedactions(variables?: Array<WorkflowVariable>): Array<string> {
    const secrets: Array<string> = variables
      ? getSecretWorkflowVariableValues(variables)
      : this.secrets;

    if (this.sensitiveValues.isEmpty()) {
      return secrets;
    }

    return getSecretValuesForRedaction([
      ...secrets,
      ...this.sensitiveValues.getTexts(),
    ]);
  }

  /*
   * One line of the run's text log (#11476): a message as it is, a value as
   * its JSON - an object's values each on its own. Secrets and the values
   * steps marked sensitive are taken out of all of it first, then each value
   * is cut to MAX_LOG_VALUE_LENGTH characters with how much was left out,
   * so a secret the cut would split is still taken out whole.
   */
  public log(data: string | JSONObject | JSONArray | Error | JSONValue): void {
    if (!this.logs) {
      this.logs = [];
    }

    if (data instanceof Exception) {
      data = data.getMessage();
    }

    const redactions: Array<string> = this.getRedactions();
    let line: string;

    if (typeof data === "string") {
      line = cutLogText(redactSecretsFromString(data, redactions));
    } else if (data && typeof data === "object" && !Array.isArray(data)) {
      line = JSON.stringify(
        cutLogValues(
          redactSecretValues(data as JSONValue, redactions) as JSONObject,
        ),
      );
    } else {
      line = cutLogText(
        redactSecretsFromString(String(JSON.stringify(data)), redactions),
      );
    }

    this.logs.push(
      OneUptimeDate.getCurrentDateAsFormattedString({
        showSeconds: true,
      }) +
        ": " +
        line,
    );

    const maxChars: number = getMaxWorkflowLogChars();
    if (this.logs.length > 64) {
      let totalChars: number = 0;
      for (const entry of this.logs) {
        totalChars += entry.length + 1;
      }
      if (totalChars > maxChars * 2) {
        this.logs = [capWorkflowLogsText(this.logs.join("\n"), maxChars)];
      }
    }
  }

  /**
   * Reduce a run stack to the single component the caller asked for.
   *
   * Throws when that component is not in the graph, rather than falling back to
   * a full run — a request to run one step must never turn into a request to
   * run the whole workflow.
   */
  public narrowRunStackToSingleComponent(
    runStack: RunStack,
    componentId: string,
  ): RunStack {
    const item: RunStackItem | undefined = runStack.stack[componentId];

    if (!item) {
      throw new BadDataException(
        "Cannot run step " +
          componentId +
          ": there is no step with that id in this workflow.",
      );
    }

    return {
      startWithComponentId: componentId,
      stack: {
        [componentId]: {
          node: item.node,
          // No out ports: nothing downstream of this step should follow.
          outPorts: {},
        },
      },
    };
  }

  public async makeRunStack(graph: JSONObject): Promise<RunStack> {
    const nodes: Array<any> = graph["nodes"] as Array<any>;

    const edges: Array<any> = graph["edges"] as Array<any>;

    if (nodes.length === 0) {
      return {
        startWithComponentId: "",
        stack: {},
      };
    }

    const runStackItems: Dictionary<RunStackItem> = {};

    for (const node of nodes) {
      if ((node.data as NodeDataProp).nodeType === NodeType.PlaceholderNode) {
        continue;
      }

      const item: RunStackItem = {
        outPorts: {},
        node: node.data as NodeDataProp,
      };

      if (!AllComponents[item.node.metadataId]) {
        // metadata not found.
        throw new BadDataException(
          "Metadata not found for " + item.node.metadataId,
        );
      }

      item.node.metadata = AllComponents[
        item.node.metadataId
      ] as ComponentMetadata;

      // check other components connected to this component.

      const thisComponentId: string = node.id;

      for (const edge of edges) {
        if (edge.source !== thisComponentId) {
          // this edge does not connect to this component.
          continue;
        }

        if (!item.outPorts[edge["sourceHandle"]]) {
          item.outPorts[edge["sourceHandle"]] = [];
        }

        const connectedNode: any = nodes.find((n: any) => {
          return n.id === edge.target;
        });

        if (connectedNode) {
          item.outPorts[edge["sourceHandle"]]?.push(
            (connectedNode.data as NodeDataProp).id,
          );
        }
      }

      runStackItems[node.data.id] = item;
    }

    const trigger: any | undefined = nodes.find((n: any) => {
      return (
        (n.data as NodeDataProp).componentType === ComponentType.Trigger &&
        (n.data as NodeDataProp).nodeType === NodeType.Node
      );
    });

    return {
      stack: runStackItems,
      startWithComponentId: trigger ? (trigger.data as NodeDataProp).id : "",
    };
  }
}

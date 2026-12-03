import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import ProjectBlockedException from "Common/Types/Exception/ProjectBlockedException";
import ObjectID from "Common/Types/ObjectID";
import ComponentID from "Common/Types/Workflow/ComponentID";
import PositiveNumber from "Common/Types/PositiveNumber";
import CronTab from "Common/Utils/CronTab";
import WorkflowPlan, {
  doesPlanRunWorkflows,
  getWorkflowPlanRefusalMessage,
} from "Common/Types/Workflow/WorkflowPlan";
import WorkflowStatus, {
  WORKFLOW_STATUSES_THAT_ARE_NOT_RUNS,
} from "Common/Types/Workflow/WorkflowStatus";
import { WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE } from "Common/Types/Workflow/WorkflowArchive";
import {
  RunAgainColumns,
  getRunAgainColumns,
} from "Common/Types/Workflow/WorkflowRunAgain";
import {
  WORKFLOW_TURNED_OFF_MESSAGE,
  getWorkflowTestRunLogLine,
  getWorkflowTestRunStarter,
} from "Common/Types/Workflow/WorkflowEnabled";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import ProjectService from "Common/Server/Services/ProjectService";
import UserService from "Common/Server/Services/UserService";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import { ExecuteWorkflowType } from "Common/Server/Types/Workflow/TriggerCode";
import VMAPI from "Common/Server/Utils/VM/VMAPI";
import logger from "Common/Server/Utils/Logger";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";
import ProductKey from "Common/Types/Product/ProductKey";
import User from "Common/Models/DatabaseModels/User";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import WorkflowVariable from "Common/Models/DatabaseModels/WorkflowVariable";
import {
  getSecretValuesForRedaction,
  getSecretWorkflowVariableValues,
  redactSecretsFromString,
} from "../Utils/SecretRedaction";
import { buildWorkflowRunJobData } from "../Utils/WorkflowRunJob";
import WorkflowRunArguments, {
  RunArgumentsForJob,
} from "../Utils/WorkflowRunArguments";

/*
 * What a project's plan says about one more workflow run now: `refusal` is
 * the line its run log gives when the run is refused, null when it may go
 * ahead. `plan` is the project's plan, null with billing off.
 */
export interface WorkflowPlanCheck {
  plan: PlanType | null;
  refusal: string | null;
}

/*
 * Short-lived Redis counter caching each project's rolling 30-day workflow
 * run count so hot workflow triggers do not execute a 30-day Postgres COUNT(*)
 * on every trigger. Lazily seeded from Postgres on miss and atomically
 * incremented when runs are queued; bounded TTL limits drift as old runs age
 * out of the 30-day window.
 */
const WORKFLOW_QUOTA_KEY_PREFIX: string = "oneuptime:workflow:quota:30d:";
const DEFAULT_WORKFLOW_QUOTA_TTL_SECONDS: number = 300;
const INCREMENT_IF_EXISTS_LUA: string =
  "if redis.call('EXISTS', KEYS[1]) == 1 then return redis.call('INCR', KEYS[1]) end return -1";

function getWorkflowQuotaCacheTtlSeconds(): number {
  const raw: string | undefined =
    process.env["WORKFLOW_QUOTA_CACHE_TTL_SECONDS"];
  if (!raw) {
    return DEFAULT_WORKFLOW_QUOTA_TTL_SECONDS;
  }
  const parsed: number = parseInt(raw, 10);
  if (!Number.isFinite(parsed) || parsed < 0) {
    return DEFAULT_WORKFLOW_QUOTA_TTL_SECONDS;
  }
  return parsed;
}

export default class QueueWorkflow {
  /*
   * Removes a workflow's schedule from the Workflow queue. Keyed by the
   * workflow id, which is the job NAME of every scheduled run, so it still
   * works once the row (and the repeatableJobKey stored on it) is gone.
   * Idempotent: a workflow with no schedule, or no row, is a no-op.
   */
  public static async removeWorkflow(workflowId: ObjectID): Promise<void> {
    await Queue.removeRepeatableByName(
      QueueName.Workflow,
      workflowId.toString(),
    );

    // Clears the key if the row is still there; a missing row updates nothing.
    await WorkflowService.updateOneById({
      id: workflowId,
      data: {
        repeatableJobKey: null!,
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });
  }

  /*
   * The persisted schedule if the workflow should have a repeatable on the
   * queue - it exists, is on, is not archived, and its trigger is a Schedule
   * with a schedule set - otherwise null.
   */
  private static async getWantedSchedule(
    workflowId: ObjectID,
  ): Promise<{ projectId: ObjectID | undefined; schedule: string } | null> {
    const workflow: Workflow | null = await WorkflowService.findOneById({
      id: workflowId,
      select: {
        isEnabled: true,
        isArchived: true,
        projectId: true,
        triggerId: true,
        triggerArguments: true,
      },
      props: {
        isRoot: true,
      },
    });

    const schedule: unknown = workflow?.triggerArguments?.["schedule"];

    if (
      !workflow ||
      !workflow.isEnabled ||
      workflow.isArchived ||
      workflow.triggerId !== ComponentID.Schedule ||
      !schedule
    ) {
      return null;
    }

    return { projectId: workflow.projectId, schedule: schedule as string };
  }

  /*
   * Whether the persisted workflow still wants a schedule and, when a cron
   * pattern is given, that it is still the workflow's current one (variables
   * resolved), so a stale registration of an old cron is not replayed.
   */
  public static async isScheduleCurrent(
    workflowId: ObjectID,
    cronPattern?: string,
  ): Promise<boolean> {
    const wanted: { projectId: ObjectID | undefined; schedule: string } | null =
      await QueueWorkflow.getWantedSchedule(workflowId);

    if (!wanted) {
      return false;
    }

    if (!cronPattern || !wanted.projectId) {
      return true;
    }

    const resolution: { cron: string; error: string | null } =
      await QueueWorkflow.resolveScheduleCron(
        wanted.projectId,
        workflowId,
        wanted.schedule,
      );

    return !resolution.error && resolution.cron === cronPattern;
  }

  /*
   * Makes the queue match the persisted workflow: if it should not be
   * scheduled (deleted, off, archived, another trigger, no trigger) its
   * repeatable is removed. Registering a wanted schedule stays with the
   * Schedule trigger, which resolves variables and checks the plan.
   */
  public static async reconcileSchedule(workflowId: ObjectID): Promise<void> {
    if (!(await QueueWorkflow.isScheduleCurrent(workflowId))) {
      await QueueWorkflow.removeWorkflow(workflowId);
    }
  }

  public static async addWorkflowToQueue(
    executeWorkflow: ExecuteWorkflowType,
    scheduleAt?: string,
  ): Promise<void> {
    const workflowId: ObjectID = executeWorkflow.workflowId;

    // get workflow to see if its enabled.
    const workflow: Workflow | null = await WorkflowService.findOneById({
      id: workflowId,
      select: {
        isEnabled: true,
        isArchived: true,
        projectId: true,
        repeatableJobKey: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!workflow) {
      throw new BadDataException("Workflow not found");
    }

    /*
     * Every way of starting a run comes through here - the Run button,
     * "Run this step", a webhook call, a model event, an incoming email,
     * another workflow's Run Workflow step, and the registration of a
     * schedule - so this is where an archived workflow is stopped from
     * running at all. Checked before isEnabled: archived is the reason a
     * person needs to hear, whatever the toggle says (turning it on would
     * not make it run).
     */
    if (workflow.isArchived) {
      throw new BadDataException(WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE);
    }

    /*
     * A workflow that is turned off is started by nothing but a person.
     *
     * Off pauses what starts it on its own - its webhook URL here, and its
     * schedule, OneUptime events, incoming email and other workflows'
     * Execute Workflow steps, which also check the switch before they get
     * here - so those are refused, in words that say how to turn it on: a
     * webhook sender's delivery log or a script may be the only place the
     * refusal is read.
     *
     * A person testing the workflow - Run Workflow, Run just this step or Run
     * again, the only routes that pass startedByUserId - may run it whether it
     * is on or off: "Why do I have to enable a workflow in order to test run
     * it?" Their run goes ahead as a test run, marked as one with who started
     * it. A schedule is never a person.
     */
    const startedByUserId: ObjectID | undefined = scheduleAt
      ? undefined
      : executeWorkflow.startedByUserId;

    if (!workflow.isEnabled && !startedByUserId) {
      throw new BadDataException(WORKFLOW_TURNED_OFF_MESSAGE);
    }

    /*
     * Workflows switched off on the server (#7479): nobody starts a run -
     * Run Workflow, Run just this step and Run again are refused with who
     * can switch it on. What already runs keeps running, as everywhere
     * else a product is switched off: a schedule, a webhook, an event or
     * another workflow starts it as before, and its steps change no record
     * of a product that is off (ProductWriteRefusal).
     */
    if (startedByUserId) {
      await ServerProducts.assertProductIsOn(ProductKey.Workflows);
    }

    const isTestRun: boolean = !workflow.isEnabled;

    if (!workflow.projectId) {
      throw new BadDataException(
        "This workflow does not belong to a project and cannot be run",
      );
    }

    const projectId: ObjectID = workflow.projectId;

    /*
     * A project a master admin blocked runs no workflow until it is
     * unblocked, so a run asked for now is refused - a webhook sender is
     * told 403 - and nothing is written for it. Registering a schedule is
     * let through, so the schedule fires again once the project is
     * unblocked; the runner stops each firing while it is blocked
     * (Common/Types/Workflow/WorkflowProjectBlocked).
     */
    if (!scheduleAt && (await ProjectService.isProjectBlocked(projectId))) {
      throw new ProjectBlockedException();
    }

    // Who started a test run, as its log names them.
    const testRunStartedBy: string | undefined =
      isTestRun && startedByUserId
        ? await QueueWorkflow.getTestRunStarter(startedByUserId)
        : undefined;

    type NewRunLogFunction = (lines: Array<string>) => WorkflowLog;

    /*
     * A row of this run's log, whatever becomes of the run: it says who
     * started it, and a test run's opens with the line that says it is one.
     * It keeps what the run started with, so a person can run it again: a run
     * refused for the plan's limit too, whose delivery would otherwise be lost
     * (Types/Workflow/WorkflowRunAgain).
     */
    const newRunLog: NewRunLogFunction = (
      lines: Array<string>,
    ): WorkflowLog => {
      const time: string = OneUptimeDate.getCurrentDateAsFormattedString({
        showSeconds: true,
      });

      const runAgain: RunAgainColumns = getRunAgainColumns({
        returnValues: executeWorkflow.returnValues,
        runOnlyComponentId: executeWorkflow.runOnlyComponentId,
      });

      const runLog: WorkflowLog = new WorkflowLog();
      runLog.workflowId = workflowId;
      runLog.projectId = projectId;
      runLog.isTestRun = isTestRun;
      runLog.canRunAgain = runAgain.canRunAgain;

      if (runAgain.triggerValues) {
        runLog.triggerValues = runAgain.triggerValues;
      }

      if (startedByUserId) {
        runLog.startedByUserId = startedByUserId;
      }

      runLog.logs = [
        ...(isTestRun
          ? [getWorkflowTestRunLogLine({ startedBy: testRunStartedBy })]
          : []),
        ...lines,
      ]
        .map((line: string): string => {
          return `${time}: ${line}`;
        })
        .join("\n");

      return runLog;
    };

    /*
     * Resolve the cron pattern for scheduled workflows. The "Schedule at" value
     * can reference workflow variables (e.g. {{local.variables.schedule}} or
     * {{global.variables.cron}}). Those are only substituted at run time by the
     * runner, but the cron pattern is needed *here* at registration time to
     * create the BullMQ repeatable job. So we resolve variables now, using the
     * workflow's own local + global variables, and validate the result. An
     * unresolved or invalid pattern is surfaced as a workflow log error instead
     * of being handed to BullMQ (which would reject it and stop the workflow
     * from ever firing, silently).
     */
    let resolvedScheduleAt: string | undefined = scheduleAt;

    if (scheduleAt) {
      const resolution: { cron: string; error: string | null } =
        await QueueWorkflow.resolveScheduleCron(
          workflow.projectId,
          workflowId,
          scheduleAt,
        );

      if (resolution.error) {
        /*
         * Said in the run log as Not Scheduled: nothing was queued, so the
         * row is not a run and does not count towards the plan (#12482).
         */
        const runLog: WorkflowLog = new WorkflowLog();
        runLog.workflowId = workflowId;
        runLog.projectId = workflow.projectId;
        runLog.workflowStatus = WorkflowStatus.NotScheduled;
        runLog.logs =
          OneUptimeDate.getCurrentDateAsFormattedString({
            showSeconds: true,
          }) + `: Workflow could not be scheduled. ${resolution.error}`;

        await WorkflowLogService.create({
          data: runLog,
          props: {
            isRoot: true,
          },
        });

        logger.error(
          `Workflow ${workflowId.toString()} could not be scheduled: ${
            resolution.error
          }`,
        );

        return;
      }

      resolvedScheduleAt = resolution.cron;
    }

    //check project and plan
    const planCheck: WorkflowPlanCheck = await QueueWorkflow.checkPlan(
      workflow.projectId,
    );

    if (planCheck.refusal) {
      // Add Workflow Run Log.

      const runLog: WorkflowLog = newRunLog([planCheck.refusal]);
      runLog.workflowStatus = WorkflowStatus.WorkflowCountExceeded;

      await WorkflowLogService.create({
        data: runLog,
        props: {
          isRoot: true,
        },
      });

      return;
    }

    // Add Workflow Run Log.
    let workflowLog: WorkflowLog | null = null;
    // What the run's log row kept of its values, so it can be run again.
    let keptOnRunLog: string | undefined = undefined;
    if (!scheduleAt) {
      // if the workflow is to be run immediately.
      const runLog: WorkflowLog = newRunLog([
        `Workflow ${workflowId.toString()} Scheduled.`,
      ]);
      runLog.workflowStatus = WorkflowStatus.Scheduled;
      keptOnRunLog = runLog.triggerValues;

      workflowLog = await WorkflowLogService.create({
        data: runLog,
        props: {
          isRoot: true,
        },
      });

      if (planCheck.plan && doesPlanRunWorkflows(planCheck.plan)) {
        await QueueWorkflow.incrementMonthlyWorkflowRunCount(
          workflow.projectId,
        );
      }
    }

    /*
     * A run's job carries its values up to 256 KB; above that it says where
     * they are (Utils/WorkflowRunArguments, #12155). A schedule's job is
     * the same at every firing, has no run log yet, and carries what it
     * always carried.
     */
    const runLogId: ObjectID | null = workflowLog?._id
      ? new ObjectID(workflowLog._id.toString())
      : null;

    const runArguments: RunArgumentsForJob = runLogId
      ? await WorkflowRunArguments.keepForJob({
          workflowLogId: runLogId,
          returnValues: executeWorkflow.returnValues,
          keptOnRunLog: keptOnRunLog,
        })
      : { returnValues: executeWorkflow.returnValues };

    let job: any;

    try {
      job = await Queue.addJob(
        QueueName.Workflow,
        workflowLog
          ? (workflowLog._id?.toString() as string)
          : (workflow._id?.toString() as string),
        workflowLog
          ? (workflowLog._id?.toString() as string)
          : (workflow._id?.toString() as string),
        buildWorkflowRunJobData({
          workflowId: workflowId,
          workflowLogId: workflowLog?._id?.toString() || null,
          returnValues: runArguments.returnValues,
          argumentsKeptOn: runArguments.keptOn,
          callChain: executeWorkflow.callChain,
          runOnlyComponentId: executeWorkflow.runOnlyComponentId,
          isTestRun: isTestRun,
          testRunStartedBy: testRunStartedBy,
          isDryRun: executeWorkflow.isDryRun,
          pinnedStepOutputs: executeWorkflow.pinnedStepOutputs,
          failOnUnresolvedReferences:
            executeWorkflow.failOnUnresolvedReferences,
        }),
        {
          scheduleAt: resolvedScheduleAt,
          repeatableKey: workflow.repeatableJobKey || undefined,
          // One-off runs use a freshly minted WorkflowLog UUID as jobId, so a pre-add getJob existence lookup is redundant.
          ...(resolvedScheduleAt ? {} : { skipExistenceCheck: true }),
        },
      );
    } catch (err) {
      // No run will read the values kept for it.
      await WorkflowRunArguments.forget({
        workflowLogId: runLogId,
        argumentsKeptOn: runArguments.keptOn,
      });
      throw err;
    }

    // update workflow with repeatable key.

    if (job.repeatJobKey) {
      await WorkflowService.updateOneById({
        id: workflow.id!,
        data: {
          repeatableJobKey: job.repeatJobKey,
        },
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });
    }

    /*
     * The row was read before the job was added. If the workflow was deleted
     * or changed in between, its cleanup may already have run, so check
     * again - after the key is saved, so that removing the repeatable also
     * clears the key rather than being undone by it.
     */
    if (resolvedScheduleAt) {
      await QueueWorkflow.reconcileSchedule(workflowId);
    }
  }

  /*
   * Who started a test run, as its log names them: their name, or their email
   * when they have not set one. Undefined when the person cannot be read -
   * the log then says the run was started by hand - because a run that has
   * been asked for is not refused over a line of its log.
   */
  private static async getTestRunStarter(
    userId: ObjectID,
  ): Promise<string | undefined> {
    try {
      const user: User | null = await UserService.findOneById({
        id: userId,
        select: {
          name: true,
          email: true,
        },
        props: {
          isRoot: true,
        },
      });

      const startedBy: string =
        getWorkflowTestRunStarter(user?.name?.toString()) ||
        getWorkflowTestRunStarter(user?.email?.toString());

      return startedBy || undefined;
    } catch (err) {
      logger.error(err);
      return undefined;
    }
  }

  /**
   * Resolves the "Schedule at" cron pattern for a scheduled workflow.
   *
   * The pattern may reference workflow variables, e.g.
   * `{{local.variables.schedule}}` or `* /{{global.variables.hours}} * * *`.
   * Variables are substituted here (at registration time) from the workflow's
   * own local variables and its project's global variables, because BullMQ
   * needs a concrete cron pattern to register the repeatable job — the runner's
   * run-time variable substitution happens too late for scheduling.
   *
   * Returns the concrete cron on success, or a human-readable `error` when the
   * pattern is still unresolved (a referenced variable is missing) or is not a
   * valid cron expression. Callers should surface the error rather than pass an
   * invalid pattern to BullMQ.
   */
  private static async resolveScheduleCron(
    projectId: ObjectID,
    workflowId: ObjectID,
    rawSchedule: string,
  ): Promise<{ cron: string; error: string | null }> {
    let localVariables: Array<WorkflowVariable> = [];
    let globalVariables: Array<WorkflowVariable> = [];

    try {
      localVariables = await WorkflowVariableService.findBy({
        query: {
          workflowId: workflowId,
        },
        select: {
          name: true,
          content: true,
          // Needed to scrub secrets out of the schedule error below.
          isSecret: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

      globalVariables = await WorkflowVariableService.findBy({
        query: {
          workflowId: QueryHelper.isNull(),
          projectId: projectId,
        },
        select: {
          name: true,
          content: true,
          // Needed to scrub secrets out of the schedule error below.
          isSecret: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    } catch (err) {
      logger.error(err);
      return {
        cron: rawSchedule,
        error: `Failed to resolve schedule variables for "${rawSchedule}".`,
      };
    }

    const localVariableMap: Record<string, string> = {};
    for (const variable of localVariables) {
      localVariableMap[variable.name as string] = variable.content as string;
    }

    const globalVariableMap: Record<string, string> = {};
    for (const variable of globalVariables) {
      globalVariableMap[variable.name as string] = variable.content as string;
    }

    return QueueWorkflow.buildScheduleCronFromVariables(
      rawSchedule,
      localVariableMap,
      globalVariableMap,
      getSecretWorkflowVariableValues([...localVariables, ...globalVariables]),
    );
  }

  /**
   * Substitutes {{local.variables.*}} / {{global.variables.*}} references in a
   * schedule cron using the supplied variable maps, then validates the concrete
   * cron. Side-effect free (no database access) so the resolution + validation
   * behavior can be unit-tested directly.
   *
   * Returns the concrete cron on success, or a human-readable `error` when the
   * pattern is still unresolved (a referenced variable is missing) or is not a
   * valid cron expression.
   *
   * `secretValues` are the contents of the secret workflow variables in scope.
   * The returned `error` quotes the resolved schedule, and the caller writes it
   * straight into a WorkflowLog row that anyone with workflow read permission
   * can read — so a secret substituted into the schedule would otherwise be
   * published in plaintext by the act of being invalid. They are scrubbed from
   * the message the same way RunWorkflow scrubs the run log. The returned
   * `cron` is never scrubbed: it is handed to BullMQ, not to a reader.
   *
   * A very short secret ("0", say) will also blank out innocent occurrences of
   * that text in the message. A mangled error beats a leaked secret, and this
   * matches how the run log has always behaved.
   */
  public static buildScheduleCronFromVariables(
    rawSchedule: string,
    localVariables: Record<string, string>,
    globalVariables: Record<string, string>,
    secretValues: Array<string> = [],
  ): { cron: string; error: string | null } {
    /*
     * Normalized here rather than at the call site so a unit test (and any
     * future caller) can pass raw values in any order and still get the
     * longest-first ordering overlapping secrets depend on.
     */
    const secrets: Array<string> = getSecretValuesForRedaction(secretValues);

    type FailureFunction = (
      cron: string,
      error: string,
    ) => { cron: string; error: string | null };

    const failure: FailureFunction = (
      cron: string,
      error: string,
    ): { cron: string; error: string | null } => {
      return { cron: cron, error: redactSecretsFromString(error, secrets) };
    };

    const storageMap: {
      local: { variables: Record<string, string> };
      global: { variables: Record<string, string> };
    } = {
      local: { variables: localVariables },
      global: { variables: globalVariables },
    };

    let resolved: string = rawSchedule;

    try {
      resolved = VMAPI.replaceValueInPlace(
        storageMap as any,
        rawSchedule,
        false,
      );
    } catch (err) {
      logger.error(err);
      return failure(
        rawSchedule,
        `Failed to resolve schedule variables for "${rawSchedule}".`,
      );
    }

    resolved = (resolved || "").toString().trim();

    if (CronTab.isVariableExpression(resolved)) {
      return failure(
        resolved,
        `The schedule "${rawSchedule}" references a variable that could not be resolved. Make sure the referenced workflow or global variable exists and contains a valid cron expression.`,
      );
    }

    const validationError: string | null = CronTab.getValidationError(resolved);

    if (validationError) {
      const resolvedNote: string =
        resolved === rawSchedule ? "" : ` (resolved to "${resolved}")`;

      return failure(
        resolved,
        `The schedule "${rawSchedule}"${resolvedNote} is not a valid cron expression. ${validationError}`,
      );
    }

    return {
      cron: resolved,
      error: null,
    };
  }

  /**
   * Re-enqueue an in-flight workflow run after a Sleep step, to be resumed once
   * the delay elapses.
   *
   * Unlike `addWorkflowToQueue`, this does NOT create a new WorkflowLog (the
   * run continues on the same log) and does NOT re-check plan limits — the run
   * was already counted when it first started. The execution state to resume
   * from is persisted on the WorkflowLog row (`resumeData`).
   *
   * The job id is suffixed with `jobIdDiscriminator` so it never collides with
   * the currently-executing job (whose id is the bare workflowLogId) nor with
   * resume jobs from earlier Sleep steps in the same run.
   */
  public static getQuotaCacheKey(projectId: ObjectID): string {
    return `${WORKFLOW_QUOTA_KEY_PREFIX}${projectId.toString()}`;
  }

  public static async getMonthlyWorkflowRunCount(
    projectId: ObjectID,
  ): Promise<PositiveNumber> {
    const ttlSeconds: number = getWorkflowQuotaCacheTtlSeconds();
    const key: string = QueueWorkflow.getQuotaCacheKey(projectId);
    const client: ClientType | null = Redis.isConnected()
      ? Redis.getClient()
      : null;

    if (client && ttlSeconds > 0) {
      try {
        const cached: string | null = await client.get(key);
        if (cached !== null) {
          const parsed: number = parseInt(cached, 10);
          if (Number.isFinite(parsed) && parsed >= 0) {
            return new PositiveNumber(parsed);
          }
        }
      } catch (err) {
        logger.debug(
          `Workflow quota Redis read failed for project ${projectId.toString()}; falling back to Postgres count.`,
        );
        logger.debug(err);
      }
    }

    /*
     * The runs, not every row: a refusal and a schedule that could not be
     * set queued nothing (WORKFLOW_STATUSES_THAT_ARE_NOT_RUNS), and are not
     * counted in Valkey either (incrementMonthlyWorkflowRunCount), so a
     * count read here agrees with one kept there (#12482).
     */
    const count: PositiveNumber = await WorkflowLogService.countBy({
      query: {
        projectId: projectId,
        createdAt: QueryHelper.inBetween(
          OneUptimeDate.getSomeDaysAgo(30),
          OneUptimeDate.getCurrentDate(),
        ),
        workflowStatus: QueryHelper.notIn([
          ...WORKFLOW_STATUSES_THAT_ARE_NOT_RUNS,
        ]),
      },
      props: {
        isRoot: true,
      },
    });

    if (client && ttlSeconds > 0) {
      try {
        // NX ensures a concurrent seed does not clobber an already-incremented counter.
        await client.set(
          key,
          count.toNumber().toString(),
          "EX",
          ttlSeconds,
          "NX",
        );
      } catch (err) {
        logger.debug(
          `Workflow quota Redis seed failed for project ${projectId.toString()}.`,
        );
        logger.debug(err);
      }
    }

    return count;
  }

  /*
   * Whether the project's plan lets one more workflow run start now. Asked
   * by every run before it is queued (addWorkflowToQueue), by each firing
   * of a schedule before it runs (RunWorkflow, #12521), and by the schedule
   * reconciler before it registers a schedule.
   */
  public static async checkPlan(
    projectId: ObjectID,
  ): Promise<WorkflowPlanCheck> {
    const projectPlan: {
      plan: PlanType | null;
      isSubscriptionUnpaid: boolean;
    } = await ProjectService.getCurrentPlan(projectId);

    if (projectPlan.isSubscriptionUnpaid) {
      return {
        plan: projectPlan.plan,
        refusal: "Workflow cannot run because subscription is unpaid.",
      };
    }

    if (projectPlan.plan) {
      /*
       * A plan allows so many runs in any 30 days (WorkflowPlan), and the
       * runs already recorded in that window are counted before this one:
       * at the limit, this one is refused. (It used to be refused only past
       * the limit, so a plan of 500 ran 501, and the Free plan - which runs
       * no workflows - ran one every 30 days.) A plan that runs none is not
       * counted at all: its refusal says so, and which plan runs them.
       */
      const runsAllowed: number = WorkflowPlan[projectPlan.plan];

      const workflowCount: PositiveNumber = doesPlanRunWorkflows(
        projectPlan.plan,
      )
        ? await QueueWorkflow.getMonthlyWorkflowRunCount(projectId)
        : new PositiveNumber(0);

      if (
        !doesPlanRunWorkflows(projectPlan.plan) ||
        workflowCount.toNumber() >= runsAllowed
      ) {
        return {
          plan: projectPlan.plan,
          refusal: getWorkflowPlanRefusalMessage({
            plan: projectPlan.plan,
            runsInLast30Days: workflowCount.toNumber(),
          }),
        };
      }
    }

    return { plan: projectPlan.plan, refusal: null };
  }

  /*
   * One more run in the count kept in Valkey, when one is kept: for each run
   * queued here, and each firing of a schedule, whose row the runner writes
   * (RunWorkflow). What is refused or not scheduled is not a run, and is
   * left out here as it is left out of the count read from Postgres.
   */
  public static async incrementMonthlyWorkflowRunCount(
    projectId: ObjectID,
  ): Promise<void> {
    const ttlSeconds: number = getWorkflowQuotaCacheTtlSeconds();
    if (ttlSeconds <= 0 || !Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();
    if (!client) {
      return;
    }

    const key: string = QueueWorkflow.getQuotaCacheKey(projectId);

    try {
      await client.eval(INCREMENT_IF_EXISTS_LUA, 1, key);
    } catch (err) {
      logger.debug(
        `Workflow quota Redis increment failed for project ${projectId.toString()}.`,
      );
      logger.debug(err);
    }
  }

  public static async addResumeJobToQueue(props: {
    workflowId: ObjectID;
    workflowLogId: ObjectID;
    delayInMs: number;
    jobIdDiscriminator: string;
  }): Promise<void> {
    const workflowLogIdStr: string = props.workflowLogId.toString();

    await Queue.addJob(
      QueueName.Workflow,
      `${workflowLogIdStr}-resume-${props.jobIdDiscriminator}`,
      `${workflowLogIdStr}-resume`,
      {
        data: {},
        workflowId: props.workflowId.toString(),
        workflowLogId: workflowLogIdStr,
        isResume: true,
      },
      {
        delayInMs: props.delayInMs,
        skipExistenceCheck: true,
      },
    );
  }
}

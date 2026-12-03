import QueueWorkflow, { WorkflowPlanCheck } from "./QueueWorkflow";
import { getSecretWorkflowVariableValues } from "../Utils/SecretRedaction";
import { buildWorkflowRunJobData } from "../Utils/WorkflowRunJob";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowVariable from "Common/Models/DatabaseModels/WorkflowVariable";
import { AppVersion } from "Common/Server/EnvironmentConfig";
import Queue, { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import { isScheduleLive } from "Common/Server/Types/Workflow/Components/Schedule";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import ComponentID from "Common/Types/Workflow/ComponentID";

/*
 * KEEPS THE WORKFLOW QUEUE'S SCHEDULES IN STEP WITH THE WORKFLOW ROWS.
 *
 * A scheduled workflow fires because the Workflow queue holds a repeatable
 * job named after it, on its cron. Saving a workflow puts that job right
 * there and then (WorkflowAPI.updateWorkflow, Schedule.update). This keeps
 * the queue right when nothing is saved: after Valkey lost its data, when a
 * save could not reach the workflow service, when a schedule was refused
 * for the plan and the plan changed, or a variable its cron names did.
 *
 * Every process used to do that as it booted, one workflow at a time, each
 * reading the queue's whole repeat set again: millions of Valkey commands
 * per pod with a few thousand scheduled workflows, and every pod of a
 * rollout did it (#12147). Now one pass:
 *
 *   - reads the repeat set once, and the scheduled workflows a page at a
 *     time, with the variables their crons name in two queries a page;
 *   - leaves a schedule that is already on the queue as wanted untouched,
 *     so its next run is never taken off and put back;
 *   - registers one that is missing, on another cron or there twice, with
 *     the plan checked first, as a save does;
 *   - takes off the schedules of workflows that no longer want one, each
 *     checked against the database once more right before.
 *
 * And it runs in one process at a time (a Valkey lock), only in processes
 * that work the Workflow queue, and only when it is due: when this release
 * has not run it yet, when Valkey lost the marker a pass leaves (its data
 * went, so the schedules did too), and once the marker lapses, an hour
 * after the last pass. A process looks when it starts, every minute, and
 * when Valkey reconnects. A pod that starts when its release has already
 * run it reads one key and nothing else.
 *
 * The pass writes no run log. A schedule refused for the plan, or one whose
 * cron does not resolve, is said in the workflow's run log when it is saved
 * (QueueWorkflow.addWorkflowToQueue); every boot used to write it again,
 * and each of those rows counted towards the plan's 30-day runs.
 */

// A workflow's id is the job name of its schedule.
const WORKFLOW_ID_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

const LOCK_NAMESPACE: string = "workflow-schedule-reconcile";

type QueueClient = Awaited<ReturnType<typeof Queue.getQueue>["client"]>;

// One of a workflow's schedules on the queue.
interface ScheduleOnQueue {
  key: string;
  pattern: string | null;
}

interface CronResolution {
  cron: string;
  error: string | null;
}

export enum WorkflowScheduleReconcileOutcome {
  Reconciled = "Reconciled",
  // This release ran a pass within the hour, and Valkey still has its marker.
  AlreadyReconciled = "AlreadyReconciled",
  // Another process holds the lock and is running a pass.
  Busy = "Busy",
  // The lock was lost part way: the next check runs a pass again.
  Stopped = "Stopped",
}

export interface WorkflowScheduleReconcileResult {
  // Workflows found that want a schedule: on, not archived, with a cron.
  live: number;
  // Of those, the ones already on the queue as wanted: left untouched.
  kept: number;
  // Schedules added, or moved to another cron.
  registered: number;
  // Not registered: the project's plan refuses runs now.
  refused: number;
  // Not touched: the schedule does not resolve to a cron.
  unresolved: number;
  // Workflows whose schedules were taken off: they no longer want one.
  removed: number;
  // Workflows that could not be put right this pass (logged).
  failed: number;
  // The pass stopped part way, its lock lost.
  stopped: boolean;
}

export interface WorkflowScheduleReconcileRun {
  outcome: WorkflowScheduleReconcileOutcome;
  result?: WorkflowScheduleReconcileResult | undefined;
}

export default class WorkflowScheduleReconciler {
  // How long a pass counts for: the marker it leaves lapses after this.
  public static readonly RECONCILE_EVERY_MS: number = 60 * 60 * 1000;

  /*
   * How often a process that works the queue looks whether a pass is due:
   * one EXISTS on Valkey. Often, so schedules Valkey lost without a
   * reconnect (a FLUSHALL), or that a failed pass left out, are back within
   * a minute or two.
   */
  public static readonly CHECK_EVERY_MS: number = 60 * 1000;

  // Spread over the checks, so the pods of a rollout do not look in step.
  public static readonly CHECK_SPREAD_MS: number = 15 * 1000;

  // The lock's lease, kept at every page of a pass.
  public static readonly LOCK_LEASE_MS: number = 2 * 60 * 1000;

  // Workflows read, and repeatables checked again, at a time.
  public static readonly PAGE_SIZE: number = 500;

  private static checkTimer: ReturnType<typeof setInterval> | null = null;

  private static checkInFlight: Promise<WorkflowScheduleReconcileOutcome | null> | null =
    null;

  /*
   * Starts keeping the schedules, in a process that works the Workflow
   * queue: a check now, then every CHECK_EVERY_MS. Idempotent.
   */
  public static start(): void {
    if (this.checkTimer) {
      return;
    }

    const everyMs: number =
      this.CHECK_EVERY_MS + Math.floor(Math.random() * this.CHECK_SPREAD_MS);

    this.checkTimer = setInterval(() => {
      void this.check("periodic check");
    }, everyMs);

    // Keeping schedules is no reason to keep a process alive.
    this.checkTimer.unref?.();

    void this.check("startup");
  }

  public static stop(): void {
    if (this.checkTimer) {
      clearInterval(this.checkTimer);
      this.checkTimer = null;
    }
  }

  public static isStarted(): boolean {
    return this.checkTimer !== null;
  }

  /*
   * Valkey came back (Queue.setReconnectHandler). If it lost its data, it
   * lost the marker with the schedules, and a process that keeps them puts
   * them back now. Returns at once: the Worker queue's crons are put back
   * after this handler, and must not wait for a pass.
   */
  public static async onQueueReconnected(): Promise<void> {
    if (!this.isStarted()) {
      return;
    }

    void this.check("Valkey reconnected");
  }

  /*
   * One check, shared by everything in this process that asks while it
   * runs. Never throws: a check that fails is logged, and the next one
   * tries again.
   */
  public static check(
    reason: string,
  ): Promise<WorkflowScheduleReconcileOutcome | null> {
    if (!this.checkInFlight) {
      this.checkInFlight = this.checkOnce(reason).finally(() => {
        this.checkInFlight = null;
      });
    }

    return this.checkInFlight;
  }

  private static async checkOnce(
    reason: string,
  ): Promise<WorkflowScheduleReconcileOutcome | null> {
    try {
      const run: WorkflowScheduleReconcileRun = await this.reconcileIfDue();

      if (run.result) {
        const result: WorkflowScheduleReconcileResult = run.result;

        logger.info(
          `Workflow schedules checked against the database (${reason}): ${result.live} scheduled workflows, ${result.kept} already on the queue, ${result.registered} added or changed, ${result.removed} taken off, ${result.refused} refused for the plan, ${result.unresolved} whose cron does not resolve, ${result.failed} failed${result.stopped ? "; stopped part way, the lock was lost" : ""}.`,
        );
      }

      return run.outcome;
    } catch (err) {
      logger.error(
        `Could not check the workflow schedules (${reason}); the next check tries again.`,
      );
      logger.error(err);
      return null;
    }
  }

  /*
   * Where a pass leaves its marker: in the queue's own Valkey, which may be
   * another one than the cache's, so that losing the schedules loses the
   * marker too. One per release, so a new release runs a pass when it
   * starts.
   */
  public static getMarkerKey(): string {
    return `queue:schedules-reconciled:${QueueName.Workflow}:${AppVersion}`;
  }

  /*
   * Runs a pass unless this release ran one within the hour, holding the
   * lock that keeps passes of every process and release apart.
   */
  public static async reconcileIfDue(): Promise<WorkflowScheduleReconcileRun> {
    const client: QueueClient = await Queue.getQueue(QueueName.Workflow).client;
    const markerKey: string = this.getMarkerKey();

    if ((await client.exists(markerKey)) > 0) {
      return { outcome: WorkflowScheduleReconcileOutcome.AlreadyReconciled };
    }

    let mutex: SemaphoreMutex;

    try {
      mutex = await Semaphore.lock({
        key: QueueName.Workflow,
        namespace: LOCK_NAMESPACE,
        lockTimeout: this.LOCK_LEASE_MS,
        // One try: the process holding it runs the pass.
        acquireAttemptsLimit: 1,
        retryInterval: 1,
        /*
         * Kept at every page (keepLock), not on a timer: a pass that hangs
         * stops keeping it, and it lapses for another process to take.
         */
        refreshInterval: 0,
      });
    } catch (err) {
      if (err instanceof SemaphoreLockTimeoutError) {
        return { outcome: WorkflowScheduleReconcileOutcome.Busy };
      }

      throw err;
    }

    try {
      // A pass may have finished while this process took the lock.
      if ((await client.exists(markerKey)) > 0) {
        return { outcome: WorkflowScheduleReconcileOutcome.AlreadyReconciled };
      }

      const result: WorkflowScheduleReconcileResult = await this.reconcile({
        keepLock: (): Promise<boolean> => {
          return Semaphore.keepLock(mutex);
        },
      });

      if (result.stopped) {
        return { outcome: WorkflowScheduleReconcileOutcome.Stopped, result };
      }

      await client.set(
        markerKey,
        new Date().toISOString(),
        "PX",
        this.RECONCILE_EVERY_MS,
      );

      return { outcome: WorkflowScheduleReconcileOutcome.Reconciled, result };
    } finally {
      try {
        await Semaphore.release(mutex);
      } catch (err) {
        // It lapses within a lease anyway.
        logger.error("Could not give back the workflow schedules' lock.");
        logger.error(err);
      }
    }
  }

  /*
   * One pass, without the lock or the marker (reconcileIfDue holds those).
   * `keepLock` is asked before every page; when it answers false, the pass
   * stops there.
   */
  public static async reconcile(options?: {
    keepLock?: (() => Promise<boolean>) | undefined;
    pageSize?: number | undefined;
  }): Promise<WorkflowScheduleReconcileResult> {
    const pageSize: number = options?.pageSize || this.PAGE_SIZE;
    const keepLock: (() => Promise<boolean>) | undefined = options?.keepLock;

    const result: WorkflowScheduleReconcileResult = {
      live: 0,
      kept: 0,
      registered: 0,
      refused: 0,
      unresolved: 0,
      removed: 0,
      failed: 0,
      stopped: false,
    };

    // Every workflow's schedules on the queue, from one read of the set.
    const onQueue: Map<
      string,
      Array<ScheduleOnQueue>
    > = await this.readSchedulesOnQueue();

    // The workflows found live: their schedules are not taken off below.
    const live: Set<string> = new Set<string>();

    // One plan check per project for the whole pass.
    const planChecks: Map<string, Promise<WorkflowPlanCheck>> = new Map<
      string,
      Promise<WorkflowPlanCheck>
    >();

    await WorkflowService.forEachBatchByKeyset({
      query: {
        triggerId: ComponentID.Schedule,
        isEnabled: true,
        isArchived: false,
      },
      select: {
        _id: true,
        projectId: true,
        triggerArguments: true,
        isEnabled: true,
        isArchived: true,
        repeatableJobKey: true,
      },
      props: {
        isRoot: true,
      },
      batchSize: pageSize,
      onBatch: async (page: Array<Workflow>): Promise<boolean> => {
        if (keepLock && !(await keepLock())) {
          result.stopped = true;
          return false;
        }

        const scheduled: Array<Workflow> = page.filter(
          (workflow: Workflow): boolean => {
            return isScheduleLive(workflow) && Boolean(getSchedule(workflow));
          },
        );

        const resolutions: Map<string, CronResolution> =
          await this.resolveCrons(scheduled);

        for (const workflow of scheduled) {
          const workflowId: string = workflow._id!.toString();

          live.add(workflowId);
          result.live++;

          try {
            await this.reconcileOne({
              workflow: workflow,
              resolution: resolutions.get(workflowId)!,
              onQueue: onQueue.get(workflowId) || [],
              planChecks: planChecks,
              result: result,
            });
          } catch (err) {
            result.failed++;
            logger.error(
              `Could not put the schedule of workflow ${workflowId} on the queue; the next pass tries again.`,
            );
            logger.error(err);
          }
        }

        return true;
      },
    });

    if (result.stopped) {
      return result;
    }

    const notLive: Array<string> = Array.from(onQueue.keys()).filter(
      (workflowId: string): boolean => {
        return !live.has(workflowId);
      },
    );

    for (let start: number = 0; start < notLive.length; start += pageSize) {
      if (keepLock && !(await keepLock())) {
        result.stopped = true;
        return result;
      }

      await this.takeOffUnwanted({
        workflowIds: notLive.slice(start, start + pageSize),
        onQueue: onQueue,
        result: result,
      });
    }

    return result;
  }

  private static async readSchedulesOnQueue(): Promise<
    Map<string, Array<ScheduleOnQueue>>
  > {
    const onQueue: Map<string, Array<ScheduleOnQueue>> = new Map<
      string,
      Array<ScheduleOnQueue>
    >();

    const repeatables: Array<{
      key: string;
      name: string;
      pattern?: string | null | undefined;
    }> = await Queue.getQueue(QueueName.Workflow).getRepeatableJobs();

    for (const repeatable of repeatables) {
      // Not a workflow's schedule: left alone.
      if (!WORKFLOW_ID_PATTERN.test(repeatable.name)) {
        continue;
      }

      const schedules: Array<ScheduleOnQueue> =
        onQueue.get(repeatable.name) || [];

      schedules.push({
        key: repeatable.key,
        pattern: repeatable.pattern || null,
      });

      onQueue.set(repeatable.name, schedules);
    }

    return onQueue;
  }

  private static async reconcileOne(data: {
    workflow: Workflow;
    resolution: CronResolution;
    onQueue: Array<ScheduleOnQueue>;
    planChecks: Map<string, Promise<WorkflowPlanCheck>>;
    result: WorkflowScheduleReconcileResult;
  }): Promise<void> {
    const workflowId: string = data.workflow._id!.toString();

    if (data.resolution.error) {
      /*
       * A schedule that gives no cron - a variable it names is gone, or it
       * resolves to something that is no cron - is left on the queue as it
       * is, as registering it always has. The run log says what is wrong
       * when the workflow is saved.
       */
      data.result.unresolved++;
      logger.warn(
        `The schedule of workflow ${workflowId} was left as it is: ${data.resolution.error}`,
      );
      return;
    }

    const cron: string = data.resolution.cron;
    const only: ScheduleOnQueue | undefined =
      data.onQueue.length === 1 ? data.onQueue[0] : undefined;

    if (only && only.pattern === cron) {
      data.result.kept++;

      // The key a save removes the schedule by, when it changes the cron.
      if (data.workflow.repeatableJobKey !== only.key) {
        await this.saveRepeatableJobKey(workflowId, only.key);
      }

      return;
    }

    /*
     * Missing, on another cron, or there more than once: registered as a
     * save registers it, plan first. A refused one is left as it is.
     */
    if (!data.workflow.projectId) {
      data.result.failed++;
      logger.error(
        `Workflow ${workflowId} belongs to no project, so its schedule cannot be registered.`,
      );
      return;
    }

    const projectId: string = data.workflow.projectId.toString();

    let planCheck: Promise<WorkflowPlanCheck> | undefined =
      data.planChecks.get(projectId);

    if (!planCheck) {
      planCheck = QueueWorkflow.checkPlan(data.workflow.projectId);
      data.planChecks.set(projectId, planCheck);
    }

    if ((await planCheck).refusal) {
      data.result.refused++;
      return;
    }

    const job: QueueJob = await Queue.putSchedule(QueueName.Workflow, {
      jobId: workflowId,
      jobName: workflowId,
      // As QueueWorkflow.addWorkflowToQueue writes a schedule's runs.
      data: buildWorkflowRunJobData({
        workflowId: workflowId,
        workflowLogId: null,
        returnValues: {},
      }),
      scheduleAt: cron,
      replaceKeys: data.onQueue.map((schedule: ScheduleOnQueue): string => {
        return schedule.key;
      }),
    });

    data.result.registered++;

    if (
      job.repeatJobKey &&
      job.repeatJobKey !== data.workflow.repeatableJobKey
    ) {
      await this.saveRepeatableJobKey(workflowId, job.repeatJobKey);
    }
  }

  /*
   * Takes off the schedules of workflows the pass did not find live: deleted,
   * turned off, archived, moved to another trigger. Each is read once more
   * first, so a workflow made live since the pass read its page keeps its
   * schedule.
   */
  private static async takeOffUnwanted(data: {
    workflowIds: Array<string>;
    onQueue: Map<string, Array<ScheduleOnQueue>>;
    result: WorkflowScheduleReconcileResult;
  }): Promise<void> {
    const rows: Array<Workflow> = await WorkflowService.findBy({
      query: {
        _id: QueryHelper.anyOfIds(data.workflowIds),
      },
      select: {
        _id: true,
        triggerId: true,
        triggerArguments: true,
        isEnabled: true,
        isArchived: true,
        repeatableJobKey: true,
      },
      props: {
        isRoot: true,
      },
      skip: 0,
      limit: data.workflowIds.length,
    });

    const rowsById: Map<string, Workflow> = new Map<string, Workflow>();

    for (const row of rows) {
      rowsById.set(row._id!.toString(), row);
    }

    const queue: ReturnType<typeof Queue.getQueue> = Queue.getQueue(
      QueueName.Workflow,
    );

    for (const workflowId of data.workflowIds) {
      const row: Workflow | undefined = rowsById.get(workflowId);

      if (
        row &&
        row.triggerId === ComponentID.Schedule &&
        isScheduleLive(row) &&
        getSchedule(row)
      ) {
        continue;
      }

      try {
        for (const schedule of data.onQueue.get(workflowId) || []) {
          // Also takes off its next run, so it fires no more.
          await queue.removeRepeatableByKey(schedule.key);
        }

        data.result.removed++;

        if (row?.repeatableJobKey) {
          await this.saveRepeatableJobKey(workflowId, null);
        }
      } catch (err) {
        data.result.failed++;
        logger.error(
          `Could not take the schedule of workflow ${workflowId} off the queue; the next pass tries again.`,
        );
        logger.error(err);
      }
    }
  }

  /*
   * The crons of a page of scheduled workflows, variables resolved as a save
   * resolves them (QueueWorkflow.buildScheduleCronFromVariables). Only crons
   * that name a variable need any, so a page of plain crons reads none, and
   * a page that does reads its workflows' variables and their projects'
   * global ones in one query each.
   */
  private static async resolveCrons(
    workflows: Array<Workflow>,
  ): Promise<Map<string, CronResolution>> {
    const resolutions: Map<string, CronResolution> = new Map<
      string,
      CronResolution
    >();

    const naming: Array<Workflow> = workflows.filter(
      (workflow: Workflow): boolean => {
        return namesAVariable(getSchedule(workflow)!);
      },
    );

    const localVariables: Map<string, Array<WorkflowVariable>> = new Map<
      string,
      Array<WorkflowVariable>
    >();
    const globalVariables: Map<string, Array<WorkflowVariable>> = new Map<
      string,
      Array<WorkflowVariable>
    >();

    let variablesError: boolean = false;

    if (naming.length > 0) {
      try {
        await WorkflowVariableService.forEachBatchByKeyset({
          query: {
            workflowId: QueryHelper.anyOfIds(
              naming.map((workflow: Workflow): string => {
                return workflow._id!.toString();
              }),
            ),
          },
          select: {
            workflowId: true,
            name: true,
            content: true,
            // Scrubbed out of what is logged when a cron does not resolve.
            isSecret: true,
          },
          props: {
            isRoot: true,
          },
          onBatch: (variables: Array<WorkflowVariable>): void => {
            groupBy(localVariables, variables, "workflowId");
          },
        });

        const projectIds: Array<string> = Array.from(
          new Set<string>(
            naming
              .map((workflow: Workflow): string => {
                return workflow.projectId?.toString() || "";
              })
              .filter(Boolean),
          ),
        );

        if (projectIds.length > 0) {
          await WorkflowVariableService.forEachBatchByKeyset({
            query: {
              workflowId: QueryHelper.isNull(),
              projectId: QueryHelper.anyOfIds(projectIds),
            },
            select: {
              projectId: true,
              name: true,
              content: true,
              isSecret: true,
            },
            props: {
              isRoot: true,
            },
            onBatch: (variables: Array<WorkflowVariable>): void => {
              groupBy(globalVariables, variables, "projectId");
            },
          });
        }
      } catch (err) {
        logger.error(err);
        variablesError = true;
      }
    }

    for (const workflow of workflows) {
      const workflowId: string = workflow._id!.toString();
      const schedule: string = getSchedule(workflow)!;

      if (!namesAVariable(schedule)) {
        resolutions.set(
          workflowId,
          QueueWorkflow.buildScheduleCronFromVariables(schedule, {}, {}),
        );
        continue;
      }

      if (variablesError) {
        resolutions.set(workflowId, {
          cron: schedule,
          error: `Failed to resolve schedule variables for "${schedule}".`,
        });
        continue;
      }

      const locals: Array<WorkflowVariable> =
        localVariables.get(workflowId) || [];
      const globals: Array<WorkflowVariable> =
        globalVariables.get(workflow.projectId?.toString() || "") || [];

      resolutions.set(
        workflowId,
        QueueWorkflow.buildScheduleCronFromVariables(
          schedule,
          toValues(locals),
          toValues(globals),
          getSecretWorkflowVariableValues([...locals, ...globals]),
        ),
      );
    }

    return resolutions;
  }

  /*
   * Without hooks or a new updatedAt: the key is bookkeeping for the queue,
   * not a change anybody made to the workflow.
   */
  private static async saveRepeatableJobKey(
    workflowId: string,
    repeatableJobKey: string | null,
  ): Promise<void> {
    await WorkflowService.updateColumnsByIdWithoutHooks({
      id: new ObjectID(workflowId),
      data: {
        repeatableJobKey: repeatableJobKey,
      },
      skipUpdateDateColumn: true,
    });
  }
}

// The "Schedule at" a scheduled workflow was saved with, or null.
function getSchedule(workflow: Workflow): string | null {
  const schedule: unknown = workflow.triggerArguments?.["schedule"];

  return schedule ? String(schedule) : null;
}

/*
 * Whether a schedule names a variable, as VMAPI.replaceValueInPlace decides
 * whether there is anything in a value to replace.
 */
function namesAVariable(schedule: string): boolean {
  return schedule.includes("{{") && schedule.includes("}}");
}

function groupBy(
  groups: Map<string, Array<WorkflowVariable>>,
  variables: Array<WorkflowVariable>,
  column: "workflowId" | "projectId",
): void {
  for (const variable of variables) {
    const id: string | undefined = variable[column]?.toString();

    if (!id) {
      continue;
    }

    const group: Array<WorkflowVariable> = groups.get(id) || [];
    group.push(variable);
    groups.set(id, group);
  }
}

function toValues(variables: Array<WorkflowVariable>): Record<string, string> {
  const values: Record<string, string> = {};

  for (const variable of variables) {
    values[variable.name as string] = variable.content as string;
  }

  return values;
}

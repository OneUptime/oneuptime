import BadDataException from "Common/Types/Exception/BadDataException";
import NotFoundException from "Common/Types/Exception/NotFoundException";
import PayloadTooLargeException from "Common/Types/Exception/PayloadTooLargeException";
import ObjectID from "Common/Types/ObjectID";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import PartialEntity from "Common/Types/Database/PartialEntity";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import CommonAPI from "Common/Server/API/CommonAPI";
import {
  assertCanAdvanceRunbookExecutions,
  assertCanExecuteRunbooks,
} from "Common/Server/Utils/Runbook/RunbookExecutePermission";
import UserMiddleware from "Common/Server/Middleware/UserAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import logger from "Common/Server/Utils/Logger";
import RunbookService from "Common/Server/Services/RunbookService";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import AuditLogService from "Common/Server/Services/AuditLogService";
import OnBehalfOfProps from "Common/Server/Utils/AuditLog/OnBehalfOfProps";
import RunnerJobService from "Common/Server/Services/RunnerJobService";
import IncidentService from "Common/Server/Services/IncidentService";
import AlertService from "Common/Server/Services/AlertService";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import Incident from "Common/Models/DatabaseModels/Incident";
import Alert from "Common/Models/DatabaseModels/Alert";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import RunbookTriggerType from "Common/Types/Runbook/RunbookTriggerType";
import {
  RunbookInputsReadResult,
  RunbookInputsRefusal,
  hasRunbookInputs,
  readRunbookInputs,
} from "Common/Types/Runbook/RunbookInputs";
import { RunbookWebhookMessages } from "Common/Types/Runbook/RunbookWebhook";
import RunbookStepExecutionStatus from "Common/Types/Runbook/RunbookStepExecutionStatus";
import { RunbookStep } from "Common/Types/Runbook/RunbookStep";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import {
  applyRunbookStepAction,
  decideRunbookStepAction,
  RunbookStepAction,
  RunbookStepActionDecision,
} from "Common/Types/Runbook/RunbookStepAction";
import RunRunbook from "../Services/RunRunbook";
import RunbookRunAccess from "Common/Server/Utils/Runbook/RunbookRunAccess";
import { RunbookStarterClass } from "Common/Server/Utils/Runbook/RunbookStarter";
import RunbookPrivateRecordAccess from "Common/Server/Utils/Runbook/RunbookPrivateRecordAccess";
import ServerProductRoutes from "Common/Server/Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "Common/Types/Product/ProductKey";

export default class RunbookAPI {
  public router!: ExpressRouter;

  public constructor() {
    this.router = Express.getRouter();

    this.router.post(
      `/run/:runbookId`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Runbooks),
      this.runRunbook,
    );

    this.router.post(
      `/execution/:executionId/step/:stepId/complete`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Runbooks),
      this.completeManualStep,
    );

    this.router.post(
      `/execution/:executionId/step/:stepId/skip`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Runbooks),
      this.skipStep,
    );

    this.router.post(
      `/execution/:executionId/cancel`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Runbooks),
      this.cancelExecution,
    );
  }

  public async runRunbook(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const runbookId: string | undefined = req.params["runbookId"];

      if (!runbookId) {
        throw new BadDataException("runbookId not found in URL");
      }

      /*
       * Starting a runbook runs the project's own scripts on its
       * infrastructure, so the caller must be an authenticated member of the
       * project holding a runbook-execute permission. getUserMiddleware alone
       * is not a gate: it lets an unauthenticated request through as "public"
       * and takes the project from a caller-supplied header.
       */
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectPrincipal(props);
      assertCanExecuteRunbooks(props, projectId);

      const runbook: Runbook | null = await RunbookService.findOneById({
        id: new ObjectID(runbookId),
        select: {
          _id: true,
          projectId: true,
          name: true,
          steps: true,
          isEnabled: true,
        },
        props: { isRoot: true },
      });

      if (!runbook) {
        throw new NotFoundException("Runbook not found");
      }

      CommonAPI.assertResourceBelongsToProject({
        resourceProjectId: runbook.projectId,
        projectId,
      });

      // The runbooks the grant that lets them run reaches (labels, owned).
      await RunbookRunAccess.assertMayStart({
        databaseProps: props,
        projectId,
        runbookId: new ObjectID(runbook._id!),
      });

      if (runbook.isEnabled === false) {
        throw new BadDataException("Runbook is disabled");
      }

      const steps: RunbookStep[] =
        (runbook.steps as unknown as RunbookStep[]) || [];

      if (steps.length === 0) {
        throw new BadDataException("Runbook has no steps to run");
      }

      /*
       * The steps in order, each waiting to run, with every approval before
       * the step it holds back - as every other start takes them
       * (RunbookStarter).
       */
      const stepExecutions: RunbookStepExecutionState[] =
        RunbookStarterClass.getStepExecutions(steps);

      const execution: RunbookExecution = new RunbookExecution();
      // Asserted equal to runbook.projectId above.
      execution.projectId = projectId;
      execution.runbookId = new ObjectID(runbook._id!);
      execution.runbookNameSnapshot = runbook.name || "Runbook";
      execution.status = RunbookExecutionStatus.Scheduled;
      execution.stepExecutions = stepExecutions as unknown as JSONArray;
      // A person, or the API with a person's or an API key's credentials.
      execution.triggerType = RunbookTriggerType.Manual;

      // Absent for an API key — there is no user behind the request.
      if (props.userId) {
        execution.triggeredByUserId = props.userId;
      }

      const linkageBody: Record<string, unknown> = (req.body || {}) as Record<
        string,
        unknown
      >;
      const incidentIdRaw: unknown = linkageBody["incidentId"];
      const alertIdRaw: unknown = linkageBody["alertId"];
      const smIdRaw: unknown = linkageBody["scheduledMaintenanceId"];
      const inputsRaw: unknown = linkageBody["inputs"];

      if (inputsRaw !== undefined && inputsRaw !== null) {
        const readInputs: RunbookInputsReadResult =
          readRunbookInputs(inputsRaw);

        if (readInputs.isRefused) {
          if (readInputs.refusal === RunbookInputsRefusal.TooLarge) {
            throw new PayloadTooLargeException(
              RunbookWebhookMessages.bodyTooLarge,
            );
          }

          if (readInputs.refusal === RunbookInputsRefusal.TooDeep) {
            throw new BadDataException(RunbookWebhookMessages.bodyTooDeep);
          }

          if (readInputs.refusal === RunbookInputsRefusal.NulCharacter) {
            throw new BadDataException(RunbookWebhookMessages.nulCharacter);
          }

          throw new BadDataException(RunbookWebhookMessages.bodyNotAnObject);
        }

        if (hasRunbookInputs(readInputs.inputs)) {
          execution.inputs = readInputs.inputs;
        }
      }

      /*
       * The linked event must live in the caller's project. Without this an
       * execution in project A could carry project B's incidentId, and any
       * server-side consumer that dereferences it with isRoot (the AI step's
       * trigger context does) would surface another tenant's data. Read
       * with whether it is private, for the check of its owners below.
       */
      const linked: {
        incident?: Incident | null;
        alert?: Alert | null;
      } = {};

      if (typeof incidentIdRaw === "string" && incidentIdRaw.length > 0) {
        const incidentId: ObjectID = new ObjectID(incidentIdRaw);
        await assertBelongsToProject({
          entityName: "Incident",
          projectId,
          findProjectId: async (): Promise<ObjectID | undefined> => {
            const incident: Incident | null = await IncidentService.findOneById(
              {
                id: incidentId,
                select: { projectId: true, isPrivate: true },
                props: { isRoot: true },
              },
            );

            linked.incident = incident;

            return incident?.projectId;
          },
        });
        execution.incidentId = incidentId;
      }
      if (typeof alertIdRaw === "string" && alertIdRaw.length > 0) {
        const alertId: ObjectID = new ObjectID(alertIdRaw);
        await assertBelongsToProject({
          entityName: "Alert",
          projectId,
          findProjectId: async (): Promise<ObjectID | undefined> => {
            const alert: Alert | null = await AlertService.findOneById({
              id: alertId,
              select: { projectId: true, isPrivate: true },
              props: { isRoot: true },
            });

            linked.alert = alert;

            return alert?.projectId;
          },
        });
        execution.alertId = alertId;
      }
      if (typeof smIdRaw === "string" && smIdRaw.length > 0) {
        const scheduledMaintenanceId: ObjectID = new ObjectID(smIdRaw);
        await assertBelongsToProject({
          entityName: "Scheduled Maintenance",
          projectId,
          findProjectId: async (): Promise<ObjectID | undefined> => {
            return (
              await ScheduledMaintenanceService.findOneById({
                id: scheduledMaintenanceId,
                select: { projectId: true },
                props: { isRoot: true },
              })
            )?.projectId;
          },
        });
        execution.scheduledMaintenanceId = scheduledMaintenanceId;
      }

      /*
       * The incident, alert or maintenance event the run is linked to is one
       * the caller may read, by its own read rule - its labels, its owners,
       * a private incident's people - as if they had created the run
       * themselves (DatabaseService.checkNamedRecordsOf). One they may not
       * read is answered like one that does not exist. Only the link is
       * asked about: the runbook is the one their permission to run it
       * reached above (RunbookRunAccess), which reads it by that permission.
       */
      const linkedTo: RunbookExecution = new RunbookExecution();
      linkedTo.projectId = projectId;

      if (execution.incidentId) {
        linkedTo.incidentId = execution.incidentId;
      }

      if (execution.alertId) {
        linkedTo.alertId = execution.alertId;
      }

      if (execution.scheduledMaintenanceId) {
        linkedTo.scheduledMaintenanceId = execution.scheduledMaintenanceId;
      }

      await RunbookExecutionService.checkNamedRecordsOf({
        data: linkedTo,
        props: props,
      });

      /*
       * A run linked to a private incident or alert is started only with the
       * permissions of the teams that own it, of the people named as its
       * owners, and of Project Owners and Admins (#8913): the record was
       * read above as the caller's, so one they do not see was answered as
       * missing; one they see but their teams that own it may not run
       * runbooks for is refused here, saying why, and nothing runs.
       */
      await RunbookPrivateRecordAccess.assertMayStartFor({
        props: props,
        incidentId: execution.incidentId,
        alertId: execution.alertId,
        readIncident: linked.incident,
        readAlert: linked.alert,
      });

      /*
       * Written as OneUptime - the run permissions let the caller start it,
       * not the model's create permission - but in their name, so the audit
       * log says who started the run, not System.
       */
      const created: RunbookExecution = await RunbookExecutionService.create({
        data: execution,
        props: OnBehalfOfProps.get(props),
      });

      await RunRunbook.startExecution({
        runbookExecutionId: new ObjectID(created._id!),
      });

      return Response.sendJsonObjectResponse(req, res, {
        runbookExecutionId: created._id,
        status: created.status,
      });
    } catch (err) {
      next(err);
    }
  }

  public async completeManualStep(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const executionId: string | undefined = req.params["executionId"];
      const stepId: string | undefined = req.params["stepId"];

      if (!executionId || !stepId) {
        throw new BadDataException(
          "executionId and stepId are required in URL",
        );
      }

      /*
       * Completing a gated step resumes execution of the remaining steps, so
       * it needs authority over the execution, not merely over the runbook.
       */
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectPrincipal(props);
      assertCanAdvanceRunbookExecutions(props, projectId);

      await advanceStep({
        action: RunbookStepAction.Complete,
        executionId,
        stepId,
        projectId,
        databaseProps: props,
        notes: typeof req.body?.notes === "string" ? req.body.notes : undefined,
        userId: props.userId ? props.userId.toString() : undefined,
      });

      return Response.sendJsonObjectResponse(req, res, { status: "ok" });
    } catch (err) {
      next(err);
    }
  }

  public async skipStep(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const executionId: string | undefined = req.params["executionId"];
      const stepId: string | undefined = req.params["stepId"];

      if (!executionId || !stepId) {
        throw new BadDataException(
          "executionId and stepId are required in URL",
        );
      }

      /*
       * Skipping a step advances the execution past it, so it needs authority
       * over the execution, not merely over the runbook.
       */
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectPrincipal(props);
      assertCanAdvanceRunbookExecutions(props, projectId);

      await advanceStep({
        action: RunbookStepAction.Skip,
        executionId,
        stepId,
        projectId,
        databaseProps: props,
        notes:
          typeof req.body?.reason === "string" ? req.body.reason : undefined,
        userId: props.userId ? props.userId.toString() : undefined,
      });

      return Response.sendJsonObjectResponse(req, res, { status: "ok" });
    } catch (err) {
      next(err);
    }
  }

  public async cancelExecution(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const executionId: string | undefined = req.params["executionId"];

      if (!executionId) {
        throw new BadDataException("executionId is required in URL");
      }

      /*
       * Cancelling stops in-flight infrastructure work, and is never
       * available to an unauthenticated caller.
       */
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectPrincipal(props);
      assertCanAdvanceRunbookExecutions(props, projectId);

      const execution: RunbookExecution | null =
        await RunbookExecutionService.findOneById({
          id: new ObjectID(executionId),
          select: {
            _id: true,
            projectId: true,
            runbookId: true,
            status: true,
            stepExecutions: true,
            // The private record it may be linked to. See assertMayAdvanceRunOf.
            incidentId: true,
            alertId: true,
          },
          props: { isRoot: true },
        });

      if (!execution) {
        throw new NotFoundException(
          "OneUptime could not find this runbook run. It may have been deleted.",
        );
      }

      CommonAPI.assertResourceBelongsToProject({
        resourceProjectId: execution.projectId,
        projectId,
      });

      await assertMayAdvanceRunOf({
        databaseProps: props,
        projectId,
        execution: execution,
      });

      if (
        execution.status === RunbookExecutionStatus.Completed ||
        execution.status === RunbookExecutionStatus.Failed ||
        execution.status === RunbookExecutionStatus.Cancelled
      ) {
        return Response.sendJsonObjectResponse(req, res, {
          status: execution.status,
        });
      }

      const stepExecutions: RunbookStepExecutionState[] =
        (execution.stepExecutions as unknown as RunbookStepExecutionState[]) ||
        [];

      const nowIso: string = new Date().toISOString();
      for (const stepExec of stepExecutions) {
        if (
          stepExec.status === RunbookStepExecutionStatus.Pending ||
          stepExec.status === RunbookStepExecutionStatus.Running ||
          stepExec.status === RunbookStepExecutionStatus.WaitingForUser
        ) {
          stepExec.status = RunbookStepExecutionStatus.Cancelled;
          stepExec.completedAt = nowIso;
        }
      }

      /*
       * Written as OneUptime - the run permissions above let the caller
       * cancel it, not the model's update permission - but in their name:
       * the audit log says who cancelled the run, and that its status went
       * to Cancelled, which only OneUptime writes and the audit defaults
       * leave out of every other entry.
       */
      await RunbookExecutionService.updateOneById({
        id: new ObjectID(executionId),
        data: {
          status: RunbookExecutionStatus.Cancelled,
          completedAt: new Date(),
          stepExecutions: stepExecutions as unknown as JSONArray,
        } as unknown as JSONObject,
        props: OnBehalfOfProps.get(props),
        auditLogIncludeColumns: ["status"],
      });

      await RunnerJobService.cancelJobsForExecution({
        runbookExecutionId: new ObjectID(executionId),
      });

      return Response.sendJsonObjectResponse(req, res, {
        status: RunbookExecutionStatus.Cancelled,
      });
    } catch (err) {
      next(err);
    }
  }
}

/*
 * A run is moved along - a step completed or skipped, the run cancelled - by
 * whoever may run its runbook (RunbookRunAccess). A run whose runbook is
 * gone is left to the run permissions alone: there are no labels left to
 * weigh. A run linked to a private incident or alert is moved along only
 * through the teams that own it (RunbookPrivateRecordAccess, #8913), and is
 * answered as missing to someone who does not see the record.
 */
async function assertMayAdvanceRunOf(data: {
  databaseProps: DatabaseCommonInteractionProps;
  projectId: ObjectID;
  execution: RunbookExecution;
}): Promise<void> {
  await RunbookPrivateRecordAccess.assertMayAdvance({
    props: data.databaseProps,
    execution: data.execution,
  });

  if (!data.execution.runbookId) {
    return;
  }

  await RunbookRunAccess.assertMayAdvance({
    databaseProps: data.databaseProps,
    projectId: data.projectId,
    runbookId: data.execution.runbookId,
  });
}

/*
 * Throws unless the referenced event exists AND belongs to the caller's
 * project. Looks the row up with isRoot deliberately: a tenant-scoped read
 * would report "not found" for a cross-tenant ID, which is the same answer
 * we want, but we also want to reject rather than silently drop the link.
 *
 * Module scope, not a method: the route handlers are registered unbound, so
 * `this` is undefined by the time Express calls them.
 */
async function assertBelongsToProject(data: {
  entityName: string;
  projectId: ObjectID;
  findProjectId: () => Promise<ObjectID | undefined>;
}): Promise<void> {
  const entityProjectId: ObjectID | undefined = await data.findProjectId();

  if (
    !entityProjectId ||
    entityProjectId.toString() !== data.projectId.toString()
  ) {
    throw new BadDataException(
      `${data.entityName} does not belong to this project`,
    );
  }
}

/*
 * Completes or skips one step of an execution, under the rules in
 * RunbookStepAction (only the step the execution is paused on, or a later
 * plain automated step skipped ahead of time), and resumes the execution when
 * the step was the one it was paused on.
 *
 * The write is a compare-and-set on the status and version the rules were
 * checked against. Two responders approving the same step at once must not
 * both resume it: every resume enqueues a run of the execution loop, and two
 * loops over one execution would run every later step twice. Only the request
 * whose write lands moves the execution out of WaitingForManualStep, and only
 * that request enqueues it. The version stops a skip and an approval made at
 * the same moment from silently overwriting each other's step list.
 *
 * A resumed execution goes back to Scheduled — queued, not yet picked up —
 * until a Worker takes it and marks it Running. Scheduled is what the
 * stuck-execution sweep leaves alone, so a resume waiting behind a busy queue
 * is not failed for making no progress.
 *
 * The write goes round DatabaseService's hooks, so its audit entry is
 * recorded here, by the person (their props), once the action stands: after
 * the write lands, and, for a step that resumes the run, once the run is
 * queued or its pause could not be put back. A refused or lost write, and
 * one whose pause was put back, record nothing.
 */
async function advanceStep(args: {
  action: RunbookStepAction;
  executionId: string;
  stepId: string;
  projectId: ObjectID;
  databaseProps: DatabaseCommonInteractionProps;
  notes?: string | undefined;
  userId?: string | undefined;
}): Promise<void> {
  const execution: RunbookExecution | null =
    await RunbookExecutionService.findOneById({
      id: new ObjectID(args.executionId),
      select: {
        _id: true,
        projectId: true,
        runbookId: true,
        runbookNameSnapshot: true,
        status: true,
        stepExecutions: true,
        version: true,
        // The private record it may be linked to. See assertMayAdvanceRunOf.
        incidentId: true,
        alertId: true,
      },
      props: { isRoot: true },
    });

  if (!execution) {
    throw new NotFoundException("Step or execution not found");
  }

  CommonAPI.assertResourceBelongsToProject({
    resourceProjectId: execution.projectId,
    projectId: args.projectId,
  });

  await assertMayAdvanceRunOf({
    databaseProps: args.databaseProps,
    projectId: args.projectId,
    execution: execution,
  });

  const stepExecutions: RunbookStepExecutionState[] =
    (execution.stepExecutions as unknown as RunbookStepExecutionState[]) || [];

  const stepExec: RunbookStepExecutionState | undefined = stepExecutions.find(
    (s: RunbookStepExecutionState) => {
      return s.step.id === args.stepId;
    },
  );

  if (!stepExec) {
    throw new NotFoundException("Step or execution not found");
  }

  const decision: RunbookStepActionDecision = decideRunbookStepAction({
    action: args.action,
    executionStatus: execution.status,
    stepExecutions,
    stepId: args.stepId,
  });

  if (!decision.allowed) {
    throw new BadDataException(decision.reason);
  }

  const stepExecutionsBefore: JSONArray = JSON.parse(
    JSON.stringify(stepExecutions),
  ) as JSONArray;

  /*
   * Ticking a Manual step off, skipping a step, or approving one: a step
   * that waits for approval before it runs goes back to Pending, approved,
   * and the resumed run runs it (RunRunbook) - it is not marked done here.
   */
  applyRunbookStepAction({
    stepExecution: stepExec,
    action: args.action,
    at: new Date(),
    userId: args.userId,
    notes: args.notes,
  });

  const version: number | undefined =
    typeof execution.version === "number" ? execution.version : undefined;

  const written: boolean =
    await RunbookExecutionService.compareAndSetColumnsByIdWithoutHooks({
      id: new ObjectID(args.executionId),
      data: {
        stepExecutions: stepExecutions as unknown as JSONArray,
        ...(decision.resumesExecution
          ? { status: RunbookExecutionStatus.Scheduled }
          : {}),
        ...(version !== undefined ? { version: version + 1 } : {}),
      } as unknown as PartialEntity<RunbookExecution>,
      expectedData: {
        status: RunbookExecutionStatus.WaitingForManualStep,
        ...(version !== undefined ? { version } : {}),
      } as unknown as PartialEntity<RunbookExecution>,
    });

  if (!written) {
    throw new BadDataException(
      "This execution changed while your request was being handled, so nothing was updated. Someone may have just acted on it — refresh and try again.",
    );
  }

  const recordAction: () => Promise<void> = async (): Promise<void> => {
    await recordStepActionInAuditLog({
      execution,
      stepExecutionsBefore,
      stepExecutionsAfter: stepExecutions,
      props: args.databaseProps,
    });
  };

  if (!decision.resumesExecution) {
    await recordAction();
    return;
  }

  try {
    await RunRunbook.startExecution({
      runbookExecutionId: new ObjectID(args.executionId),
    });
  } catch (err) {
    /*
     * A Scheduled execution without its queue job waits for
     * Runbook:RequeueLostScheduledRuns to queue it again, minutes later
     * (#12934), and the step is no longer waiting, so it could not be
     * approved again either. Put the pause back — unless a Worker has taken
     * the run after all — so the request can simply be retried.
     */
    let isPauseRestored: boolean = false;

    try {
      isPauseRestored =
        await RunbookExecutionService.compareAndSetColumnsByIdWithoutHooks({
          id: new ObjectID(args.executionId),
          data: {
            stepExecutions: stepExecutionsBefore,
            status: RunbookExecutionStatus.WaitingForManualStep,
            ...(version !== undefined ? { version: version + 2 } : {}),
          } as unknown as PartialEntity<RunbookExecution>,
          expectedData: {
            status: RunbookExecutionStatus.Scheduled,
            ...(version !== undefined ? { version: version + 1 } : {}),
          } as unknown as PartialEntity<RunbookExecution>,
        });
    } catch (rollbackError) {
      logger.error(
        `Runbook execution ${args.executionId} could not be queued to resume, and its pause could not be restored:`,
        { service: "runbook" },
      );
      logger.error(rollbackError, { service: "runbook" });
    }

    // The pause stayed undone - a Worker took the run - so the action stands.
    if (!isPauseRestored) {
      await recordAction();
    }

    throw err;
  }

  await recordAction();
}

/*
 * A step approved, completed or skipped, in the run's audit log (it rolls up
 * to its runbook's Audit Logs): an Update entry by the person, whose step
 * list reads as what they did - "Approved "Restart the API" (step 3)" - and
 * never as the list, so no step's output and no note they typed is in it
 * (AuditLogColumnSummaries). The run's status going back to Scheduled is
 * OneUptime's bookkeeping of what they did, and stays out, as the audit
 * defaults leave it out of every entry. Like every audit write, it never
 * fails the action it records (AuditLogService).
 */
async function recordStepActionInAuditLog(data: {
  execution: RunbookExecution;
  stepExecutionsBefore: JSONArray;
  stepExecutionsAfter: Array<RunbookStepExecutionState>;
  props: DatabaseCommonInteractionProps;
}): Promise<void> {
  const before: RunbookExecution = new RunbookExecution(
    new ObjectID(data.execution._id!.toString()),
  );

  if (data.execution.projectId) {
    before.projectId = data.execution.projectId;
  }

  if (data.execution.runbookId) {
    before.runbookId = data.execution.runbookId;
  }

  if (data.execution.runbookNameSnapshot) {
    before.runbookNameSnapshot = data.execution.runbookNameSnapshot;
  }

  if (data.execution.status) {
    before.status = data.execution.status;
  }

  before.stepExecutions = data.stepExecutionsBefore;

  await AuditLogService.recordUpdate({
    model: new RunbookExecution(),
    before,
    updatedFields: {
      stepExecutions: data.stepExecutionsAfter as unknown as JSONArray,
    },
    itemId: new ObjectID(data.execution._id!.toString()),
    props: data.props,
  });
}

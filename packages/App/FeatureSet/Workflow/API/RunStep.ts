import QueueWorkflow from "../Services/QueueWorkflow";
import WorkflowRunAccess from "../Utils/WorkflowRunAccess";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import CommonAPI from "Common/Server/API/CommonAPI";
import UserMiddleware from "Common/Server/Middleware/UserAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import ServerProductRoutes from "Common/Server/Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "Common/Types/Product/ProductKey";

/**
 * "Run just this step" from the workflow builder.
 *
 * This runs the step FOR REAL. There is no notion of a safe or read-only
 * component anywhere in the product: roughly half the registry sends messages,
 * calls arbitrary URLs, or creates, updates and deletes rows, and none of that
 * is undone afterwards. The endpoint is named and worded accordingly, and the
 * dashboard confirms before calling it.
 *
 * It deliberately does NOT execute the component itself. It enqueues an
 * ordinary workflow run that happens to be narrowed to one step, so it inherits
 * everything a run already has and adds no new execution path:
 *
 *   - the workflow must not be archived, the subscription must be paid, and
 *     the project's plan run-limit is respected
 *     (QueueWorkflow.addWorkflowToQueue). A workflow that is turned off is
 *     run all the same, as a test run: off pauses its trigger, not a person
 *     testing it, and the run says it was a test and who started it
 *   - a WorkflowLog row is written, so a step that sends a message or deletes
 *     rows leaves an audit trail like any other run
 *   - the component executes on a worker, not inside the API process, which
 *     the deployment topology deliberately separates (DISABLE_QUEUE_WORKERS on
 *     the api role)
 *   - logs and returned values are redacted by the runner's existing rules
 *     rather than being handed back in the HTTP response
 *
 * The caller gets "Scheduled", exactly as the manual run does, and reads the
 * result from the run's step trace.
 */
export default class RunStepAPI {
  public router!: ExpressRouter;

  public constructor() {
    this.router = Express.getRouter();

    this.router.post(
      `/run-step/:workflowId`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Workflows),
      this.runSingleStep,
    );
  }

  public async runSingleStep(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      if (!req.params["workflowId"]) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("workflowId not found in URL"),
        );
      }

      const componentId: string | undefined = req.body?.componentId;

      if (!componentId || typeof componentId !== "string") {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("componentId is required"),
        );
      }

      const workflowId: ObjectID = new ObjectID(
        req.params["workflowId"] as string,
      );

      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      /*
       * The manual run's gates, in the same order and for the same reasons -
       * see App/FeatureSet/Workflow/API/Manual.ts - with the permission an
       * edit takes. getUserMiddleware is a context loader rather than a gate,
       * so an unauthenticated request reaches here tagged Public; this route
       * runs component code, so it has to prove the caller itself.
       */
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectMember(databaseProps);

      /*
       * Running one step on its own skips every step and condition before
       * it, so it can do what the workflow as built never would: a builder's
       * test, which takes permission to edit this workflow - Workflow
       * Members, who may run the whole workflow, may not run one step of it.
       * The tenant above is only the project the caller claimed in the
       * header, so the workflow's own project must match it, and the
       * workflow must be one the caller may change (WorkflowRunAccess).
       */
      await WorkflowRunAccess.assertMayRunStep({
        databaseProps: databaseProps,
        projectId: projectId,
        workflowId: workflowId,
      });

      const isDryRun: boolean = req.body?.isDryRun === true;
      const failOnUnresolvedReferences: boolean =
        req.body?.failOnUnresolvedReferences === true;
      const pinnedStepOutputs: JSONObject | undefined =
        RunStepAPI.parsePinnedStepOutputs(req.body?.pinnedStepOutputs);

      // Recorded as this person's, which is what lets it run while off.
      await QueueWorkflow.addWorkflowToQueue({
        workflowId: workflowId,
        returnValues: {},
        runOnlyComponentId: componentId,
        startedByUserId: databaseProps.userId,
        ...(isDryRun ? { isDryRun: true } : {}),
        ...(pinnedStepOutputs ? { pinnedStepOutputs } : {}),
        ...(failOnUnresolvedReferences
          ? { failOnUnresolvedReferences: true }
          : {}),
      });

      return Response.sendJsonObjectResponse(req, res, {
        status: "Scheduled",
      });
    } catch (err) {
      next(err);
    }
  }

  /**
   * Validates optional pinned upstream step outputs supplied when testing a
   * single step. Accepts `{ [componentId]: { [returnValueId]: value } }` (or
   * `{ [componentId]: { returnValues: { ... } } }`), bounded so a single test
   * request cannot stuff an unbounded payload into the workflow queue.
   */
  public static parsePinnedStepOutputs(value: unknown): JSONObject | undefined {
    if (value === undefined || value === null) {
      return undefined;
    }

    if (typeof value !== "object" || Array.isArray(value)) {
      throw new BadDataException(
        "Pinned step outputs must be a JSON object mapping step IDs to their return values.",
      );
    }

    const raw: JSONObject = value as JSONObject;
    const keys: Array<string> = Object.keys(raw);

    if (keys.length === 0) {
      return undefined;
    }

    if (keys.length > 50) {
      throw new BadDataException(
        "Pinned step outputs can include at most 50 upstream steps.",
      );
    }

    let serialized: string;

    try {
      serialized = JSON.stringify(raw);
    } catch {
      throw new BadDataException("Pinned step outputs must be valid JSON.");
    }

    if (serialized.length > 100 * 1024) {
      throw new BadDataException(
        "Pinned step outputs must be smaller than 100\u00a0KB.",
      );
    }

    const normalized: JSONObject = {};

    for (const stepId of keys) {
      const trimmedId: string = stepId.trim();

      if (!trimmedId || trimmedId.length > 200) {
        throw new BadDataException(
          "Each key in pinnedStepOutputs must be a valid step ID.",
        );
      }

      const entry: unknown = raw[stepId];

      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        throw new BadDataException(
          `Pinned output for step "${trimmedId}" must be a JSON object.`,
        );
      }

      const entryObj: JSONObject = entry as JSONObject;

      if (
        entryObj["returnValues"] &&
        typeof entryObj["returnValues"] === "object" &&
        !Array.isArray(entryObj["returnValues"]) &&
        Object.keys(entryObj).length === 1
      ) {
        normalized[trimmedId] = entryObj["returnValues"] as JSONObject;
      } else {
        normalized[trimmedId] = entryObj;
      }
    }

    return normalized;
  }
}

import ComponentCode, { RunOptions, RunReturnType } from "../../ComponentCode";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import RunbookTriggerType from "../../../../../Types/Runbook/RunbookTriggerType";
import ComponentMetadata, {
  Port,
} from "../../../../../Types/Workflow/Component";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import RunbookComponents from "../../../../../Types/Workflow/Components/Runbook";
import RunbookStarter, {
  RunbookStartRefusal,
  RunbookStartResult,
} from "../../../../Utils/Runbook/RunbookStarter";
import { describeRunbookRefusal } from "../../../../Utils/SecurityPlaybook/SecurityPlaybookResponseSteps";
import CaptureSpan from "../../../../Utils/Telemetry/CaptureSpan";

export default class RunRunbook extends ComponentCode {
  public constructor() {
    super();

    const Component: ComponentMetadata | undefined = RunbookComponents.find(
      (i: ComponentMetadata) => {
        return i.id === ComponentID.RunbookRun;
      },
    );

    if (!Component) {
      throw new BadDataException("Run Runbook component not found.");
    }

    this.setMetadata(Component);
  }

  @CaptureSpan()
  public override async run(
    args: JSONObject,
    options: RunOptions,
  ): Promise<RunReturnType> {
    const outPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "out";
      },
    );
    const errorPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "error";
      },
    );

    if (!outPort) {
      throw options.onError(new BadDataException("Out port not found."));
    }

    if (!errorPort) {
      throw options.onError(new BadDataException("Error port not found."));
    }

    try {
      const runbookIdRaw: string = args["runbookId"]
        ? args["runbookId"].toString().trim()
        : "";

      if (!runbookIdRaw) {
        throw new BadDataException("Runbook ID is required.");
      }

      if (!ObjectID.isValidUUID(runbookIdRaw)) {
        throw new BadDataException(
          `Runbook ID is not a valid ID: ${runbookIdRaw}.`,
        );
      }

      const runbookId: ObjectID = new ObjectID(runbookIdRaw);
      let inputs: JSONObject | undefined = undefined;
      const rawInputs: unknown = args["inputs"];

      if (rawInputs !== undefined && rawInputs !== null && rawInputs !== "") {
        if (typeof rawInputs === "object" && !Array.isArray(rawInputs)) {
          inputs = rawInputs as JSONObject;
        } else if (typeof rawInputs === "string") {
          const parsed: unknown = JSON.parse(rawInputs);

          if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
            throw new BadDataException("Runbook Inputs must be a JSON object.");
          }

          inputs = parsed as JSONObject;
        } else {
          throw new BadDataException("Runbook Inputs must be a JSON object.");
        }
      }

      const linkage: {
        incidentId?: ObjectID | undefined;
        alertId?: ObjectID | undefined;
      } = {};

      const incidentIdRaw: string = args["incidentId"]
        ? args["incidentId"].toString().trim()
        : "";

      if (incidentIdRaw) {
        if (!ObjectID.isValidUUID(incidentIdRaw)) {
          throw new BadDataException(
            `Incident ID is not a valid ID: ${incidentIdRaw}.`,
          );
        }

        linkage.incidentId = new ObjectID(incidentIdRaw);
      }

      const alertIdRaw: string = args["alertId"]
        ? args["alertId"].toString().trim()
        : "";

      if (alertIdRaw) {
        if (!ObjectID.isValidUUID(alertIdRaw)) {
          throw new BadDataException(
            `Alert ID is not a valid ID: ${alertIdRaw}.`,
          );
        }

        linkage.alertId = new ObjectID(alertIdRaw);
      }

      options.log(`Starting runbook ${runbookId.toString()}...`);

      const result: RunbookStartResult = await RunbookStarter.start({
        projectId: options.projectId,
        runbookId,
        trigger: RunbookTriggerType.Workflow,
        ...(inputs ? { inputs } : {}),
        ...(linkage.incidentId || linkage.alertId ? { linkage } : {}),
        triggerDetails: {
          workflowId: options.workflowId.toString(),
        },
      });

      if (!result.isStarted) {
        const message: string = describeRunbookRefusal(
          result.refusal as RunbookStartRefusal,
          runbookId.toString(),
        );
        options.log(`Runbook could not be started: ${message}`);

        return {
          returnValues: {
            runbookExecutionId: result.execution?._id?.toString() || "",
            status: result.execution?.status || "",
            error: message,
          },
          executePort: errorPort,
        };
      }

      const executionId: string = result.execution._id?.toString() || "";
      const status: string = result.execution.status || "";

      options.log(`Runbook execution ${executionId} queued (${status}).`);

      return {
        returnValues: {
          runbookExecutionId: executionId,
          status,
        },
        executePort: outPort,
      };
    } catch (err: unknown) {
      const message: string = err instanceof Error ? err.message : String(err);
      options.log(`Failed to start runbook: ${message}`);

      return {
        returnValues: {
          runbookExecutionId: "",
          status: "",
          error: message,
        },
        executePort: errorPort,
      };
    }
  }
}

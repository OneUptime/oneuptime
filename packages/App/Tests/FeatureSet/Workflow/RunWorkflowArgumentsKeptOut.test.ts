/*
 * A RUN WHOSE JOB CARRIED NONE OF ITS VALUES (#12155), as the runner runs
 * it: the real graph reading, the real Webhook trigger and Log step from the
 * registry. Only the database and Valkey are not real.
 *
 * Its values are read back from where QueueWorkflow kept them before its
 * first step, so its trigger and the steps after it see all of them; a run
 * whose values are no longer kept stops before its first step, with the
 * reason in its log.
 */

import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import Components from "Common/Server/Types/Workflow/Components/Index";
import ComponentCode from "Common/Server/Types/Workflow/ComponentCode";
import { RunArgumentsKeptOn } from "Common/Server/Types/Workflow/Workflow";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ComponentType, NodeType } from "Common/Types/Workflow/Component";
import ComponentID from "Common/Types/Workflow/ComponentID";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import RunWorkflow from "../../../FeatureSet/Workflow/Services/RunWorkflow";
import {
  RUN_ARGUMENTS_NAMESPACE,
  RUN_ARGUMENTS_NOT_KEPT_MESSAGE,
} from "../../../FeatureSet/Workflow/Utils/WorkflowRunArguments";
import ProjectService from "Common/Server/Services/ProjectService";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

const WORKFLOW_ID: ObjectID = new ObjectID(
  "12155000-0000-4000-8000-000000000011",
);
const WORKFLOW_LOG_ID: ObjectID = new ObjectID(
  "12155000-0000-4000-8000-000000000012",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "12155000-0000-4000-8000-000000000013",
);

interface RecordedSpy {
  mock: { calls: Array<Array<unknown>> };
}

// A webhook trigger, and a Log step that writes a field of the body it got.
const GRAPH: JSONObject = JSON.parse(
  JSON.stringify({
    nodes: [
      {
        id: "canvas-webhook-1",
        type: "node",
        position: { x: 0, y: 0 },
        data: {
          id: "webhook-1",
          internalId: "runner-webhook-1",
          nodeType: NodeType.Node,
          componentType: ComponentType.Trigger,
          metadataId: ComponentID.Webhook,
          arguments: {},
          returnValues: {},
        },
      },
      {
        id: "canvas-log-1",
        type: "node",
        position: { x: 0, y: 0 },
        data: {
          id: "log-1",
          internalId: "runner-log-1",
          nodeType: NodeType.Node,
          componentType: ComponentType.Component,
          metadataId: ComponentID.Log,
          arguments: {
            value:
              "Alert: {{local.components.webhook-1.returnValues.request-body.alert}}",
          },
          returnValues: {},
        },
      },
    ],
    edges: [
      {
        id: "webhook-1-out-log-1",
        source: "canvas-webhook-1",
        sourceHandle: "out",
        target: "canvas-log-1",
        targetHandle: "in",
      },
    ],
  }),
) as JSONObject;

// A 2 MB webhook delivery.
const DELIVERY: JSONObject = {
  "request-headers": { "content-type": "application/json" },
  "request-params": {},
  "request-body": {
    alert: "Disk full on db-1",
    padding: "x".repeat(2 * 1024 * 1024),
  },
};

let updateLog: RecordedSpy;
let webhookRun: SpyInstance<ComponentCode["run"]>;

// What the trigger was run with: the values the run started with.
function triggerArguments(): Array<JSONObject> {
  return webhookRun.mock.calls.map(
    (call: Parameters<ComponentCode["run"]>): JSONObject => {
      return call[0];
    },
  );
}

beforeEach(() => {
  const workflow: Workflow = new Workflow();
  workflow.id = WORKFLOW_ID;
  workflow.projectId = PROJECT_ID;
  workflow.isEnabled = true;
  workflow.name = "Page on a full disk";
  workflow.graph = GRAPH;

  jest
    .spyOn(
      WorkflowService as unknown as {
        findOneById: (query: unknown) => Promise<Workflow | null>;
      },
      "findOneById",
    )
    .mockResolvedValue(workflow);

  jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });

  updateLog = jest
    .spyOn(
      WorkflowLogService as unknown as {
        updateColumnsByIdWithoutHooks: (update: unknown) => Promise<void>;
      },
      "updateColumnsByIdWithoutHooks",
    )
    .mockResolvedValue(undefined) as unknown as RecordedSpy;

  // The real trigger runs; the spy only records what it was run with.
  webhookRun = jest.spyOn(Components[ComponentID.Webhook]!, "run");
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function runWith(
  keptOn: RunArgumentsKeptOn,
): Promise<{ status: unknown; logs: string }> {
  const runner: RunWorkflow = new RunWorkflow();

  jest.spyOn(runner, "getVariables").mockResolvedValue({
    storageMap: {
      local: { variables: {}, components: {} },
      global: { variables: {} },
    },
    variables: [],
  });

  await runner.runWorkflow({
    // What the job carried: none of them.
    arguments: {},
    argumentsKeptOn: keptOn,
    workflowId: WORKFLOW_ID,
    workflowLogId: WORKFLOW_LOG_ID,
    timeout: 30_000,
  });

  const calls: Array<Array<unknown>> = updateLog.mock.calls;
  const persisted: JSONObject = (
    calls[calls.length - 1]?.[0] as { data: JSONObject }
  ).data;

  return {
    status: persisted["workflowStatus"],
    logs: String(persisted["logs"] || ""),
  };
}

describe("a run whose job carried none of its values", () => {
  test("values on its log row: its trigger gets every byte of them, and its steps read them", async () => {
    const row: WorkflowLog = new WorkflowLog();
    row.triggerValues = JSON.stringify(DELIVERY);
    jest.spyOn(WorkflowLogService, "findOneById").mockResolvedValue(row);

    const result: { status: unknown; logs: string } = await runWith(
      RunArgumentsKeptOn.RunLog,
    );

    expect(result.status).toBe(WorkflowStatus.Success);
    expect(triggerArguments()).toHaveLength(1);
    expect(triggerArguments()[0]).toEqual(DELIVERY);
    expect(result.logs).toContain("Alert: Disk full on db-1");
  });

  test("values in Valkey: the same", async () => {
    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(
        async (namespace: string, key: string): Promise<string | null> => {
          return namespace === RUN_ARGUMENTS_NAMESPACE &&
            key === WORKFLOW_LOG_ID.toString()
            ? JSON.stringify(DELIVERY)
            : null;
        },
      );

    const result: { status: unknown; logs: string } = await runWith(
      RunArgumentsKeptOn.Valkey,
    );

    expect(result.status).toBe(WorkflowStatus.Success);
    expect(
      (
        (triggerArguments()[0]?.["request-body"] as JSONObject)[
          "padding"
        ] as string
      ).length,
    ).toBe(2 * 1024 * 1024);
    expect(result.logs).toContain("Alert: Disk full on db-1");
  });

  test("values no longer kept: it stops before its first step, and its log says why", async () => {
    jest.spyOn(GlobalCache, "getString").mockResolvedValue(null);

    const result: { status: unknown; logs: string } = await runWith(
      RunArgumentsKeptOn.Valkey,
    );

    expect(result.status).toBe(WorkflowStatus.Error);
    expect(result.logs).toContain(RUN_ARGUMENTS_NOT_KEPT_MESSAGE);
    expect(triggerArguments()).toHaveLength(0);
  });

  test("a run whose job carried its values reads nothing back", async () => {
    const findOneById: SpyInstance<typeof WorkflowLogService.findOneById> =
      jest.spyOn(WorkflowLogService, "findOneById");
    const getString: SpyInstance<typeof GlobalCache.getString> = jest.spyOn(
      GlobalCache,
      "getString",
    );
    const runner: RunWorkflow = new RunWorkflow();
    jest.spyOn(runner, "getVariables").mockResolvedValue({
      storageMap: {
        local: { variables: {}, components: {} },
        global: { variables: {} },
      },
      variables: [],
    });

    await runner.runWorkflow({
      arguments: { "request-body": { alert: "Disk full on db-1" } },
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 30_000,
    });

    expect(findOneById).not.toHaveBeenCalled();
    expect(getString).not.toHaveBeenCalled();
    expect(triggerArguments()[0]).toEqual({
      "request-body": { alert: "Disk full on db-1" },
    });
  });
});

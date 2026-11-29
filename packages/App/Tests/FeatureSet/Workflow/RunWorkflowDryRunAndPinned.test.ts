import RunbookVariable from "Common/Models/DatabaseModels/RunbookVariable";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import WorkflowVariable from "Common/Models/DatabaseModels/WorkflowVariable";
import ProjectService from "Common/Server/Services/ProjectService";
import RunbookVariableService from "Common/Server/Services/RunbookVariableService";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import logger from "Common/Server/Utils/Logger";
import SlackUtil from "Common/Server/Utils/Workspace/Slack/Slack";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "Common/Types/Workflow/Component";
import ComponentID from "Common/Types/Workflow/ComponentID";
import { TransformOperation } from "Common/Types/Workflow/Components/Transform";
import {
  WorkflowStepTrace,
  WorkflowStepTraceEntry,
  parseTrace,
} from "Common/Types/Workflow/StepTrace";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import {
  ActiveAutomationEntityType,
  doesWorkflowTriggerForEntity,
  getWorkflowTriggerMetadataId,
} from "../../../FeatureSet/Dashboard/src/Components/Automation/ActiveAutomationsUtil";
import RunStepAPI from "../../../FeatureSet/Workflow/API/RunStep";
import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import RunWorkflow, {
  WORKFLOW_LOG_REDACTED_VALUE,
} from "../../../FeatureSet/Workflow/Services/RunWorkflow";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const WORKFLOW_ID: ObjectID = new ObjectID(
  "8a000000-0000-4000-8000-000000000001",
);
const WORKFLOW_LOG_ID: ObjectID = new ObjectID(
  "8a000000-0000-4000-8000-000000000002",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "8a000000-0000-4000-8000-000000000003",
);

interface RecordedSpy {
  mock: { calls: Array<Array<unknown>> };
}

function makeGraphNode(params: {
  reactFlowId: string;
  stepId: string;
  metadataId: string;
  componentType: ComponentType;
  title: string;
  args: JSONObject;
  inPorts?: Array<{ id: string; title: string; description: string }>;
  outPorts?: Array<{ id: string; title: string; description: string }>;
}): Record<string, unknown> {
  const data: NodeDataProp = {
    id: params.stepId,
    metadataId: params.metadataId,
    title: params.title,
    description: "",
    componentType: params.componentType,
    nodeType: NodeType.Node,
    inPorts: params.inPorts || [{ id: "in", title: "In", description: "In" }],
    outPorts: params.outPorts || [
      { id: "success", title: "Success", description: "Success" },
      { id: "error", title: "Error", description: "Error" },
    ],
    arguments: params.args,
    returnValues: {},
    error: "",
    internalId: params.reactFlowId,
    metadata: {
      id: params.metadataId,
      title: params.title,
      description: "",
      iconProp: "" as never,
      componentType: params.componentType,
      arguments: [],
      returnValues: [],
      inPorts: params.inPorts || [{ id: "in", title: "In", description: "In" }],
      outPorts: params.outPorts || [
        { id: "success", title: "Success", description: "Success" },
        { id: "error", title: "Error", description: "Error" },
      ],
      category: "Utils",
    },
  };

  return {
    id: params.reactFlowId,
    type: "node",
    position: { x: 0, y: 0 },
    data,
  };
}

function makeWorkflow(graph: JSONObject): Workflow {
  const wf: Workflow = new Workflow();
  wf._id = WORKFLOW_ID.toString();
  wf.id = WORKFLOW_ID;
  wf.projectId = PROJECT_ID;
  wf.isEnabled = true;
  wf.isArchived = false;
  wf.graph = graph;
  return wf;
}

let updateLog: RecordedSpy;

beforeEach(() => {
  jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });

  updateLog = jest
    .spyOn(WorkflowLogService as never, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never) as unknown as RecordedSpy;

  jest
    .spyOn(WorkflowLogService as never, "create")
    .mockResolvedValue(new WorkflowLog() as never);

  jest
    .spyOn(WorkflowVariableService as never, "findBy")
    .mockResolvedValue([] as never);

  jest
    .spyOn(RunbookVariableService as never, "findBy")
    .mockResolvedValue([] as never);

  jest
    .spyOn(QueueWorkflow, "removeWorkflow")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function lastLogUpdate(): Record<string, unknown> {
  const call: unknown = updateLog.mock.calls[updateLog.mock.calls.length - 1];
  return ((call as Array<unknown>)[0] as { data: Record<string, unknown> })
    .data;
}

describe("Dry-run workflow simulation", () => {
  test("evaluates triggers, templates with trimmed spaces, and pure transforms while skipping side-effect steps", async () => {
    const wfVar: WorkflowVariable = new WorkflowVariable();
    wfVar.name = "env";
    wfVar.content = "production";
    wfVar.isSecret = false;

    jest
      .spyOn(WorkflowVariableService as never, "findBy")
      .mockResolvedValue([wfVar] as never);

    const slackWebhookSpy: jest.SpyInstance = jest
      .spyOn(SlackUtil, "sendMessageToChannelViaIncomingWebhook")
      .mockResolvedValue({} as never);
    const slackConnectedSpy: jest.SpyInstance = jest
      .spyOn(SlackUtil, "sendMessage")
      .mockResolvedValue({} as never);

    const graph: JSONObject = {
      nodes: [
        makeGraphNode({
          reactFlowId: "n1",
          stepId: "manual-1",
          metadataId: ComponentID.Manual,
          componentType: ComponentType.Trigger,
          title: "Manual",
          args: {},
          inPorts: [],
          outPorts: [{ id: "success", title: "Execute", description: "" }],
        }),
        makeGraphNode({
          reactFlowId: "n2",
          stepId: "transform-1",
          metadataId: ComponentID.TransformData,
          componentType: ComponentType.Component,
          title: "Transform Data",
          args: {
            operation: TransformOperation.Uppercase,
            input: "{{ local.variables.env }}",
          },
        }),
        makeGraphNode({
          reactFlowId: "n3",
          stepId: "slack-1",
          metadataId: ComponentID.SlackSendMessageToChannel,
          componentType: ComponentType.Component,
          title: "Send Message to Slack",
          args: {
            "webhook-url": "https://hooks.slack.com/services/T0/B0/XX",
            text: "Deploy in {{local.components.transform-1.returnValues.result}}",
          },
        }),
      ],
      edges: [
        {
          id: "e1",
          source: "n1",
          sourceHandle: "success",
          target: "n2",
          targetHandle: "in",
        },
        {
          id: "e2",
          source: "n2",
          sourceHandle: "success",
          target: "n3",
          targetHandle: "in",
        },
      ],
    };

    jest
      .spyOn(WorkflowService as never, "findOneById")
      .mockResolvedValue(makeWorkflow(graph) as never);

    await new RunWorkflow().runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 5_000,
      isDryRun: true,
    });

    expect(slackWebhookSpy).not.toHaveBeenCalled();
    expect(slackConnectedSpy).not.toHaveBeenCalled();

    const saved: Record<string, unknown> = lastLogUpdate();
    expect(saved["workflowStatus"]).toBe(WorkflowStatus.Success);
    expect(String(saved["logs"] || "")).toContain("Dry run");
    expect(String(saved["logs"] || "")).toContain(
      "[Dry run] Would execute Send Message to Slack",
    );

    const trace: WorkflowStepTrace | null = parseTrace(saved["stepTrace"]);
    expect(trace?.isDryRun).toBe(true);

    const transformStep: WorkflowStepTraceEntry | undefined = trace?.steps.find(
      (s: WorkflowStepTraceEntry) => {
        return s.componentId === "transform-1";
      },
    );
    expect(transformStep?.returnValues?.["result"]).toBe("PRODUCTION");
    expect(transformStep?.isDryRunSimulated).toBeFalsy();

    const slackStep: WorkflowStepTraceEntry | undefined = trace?.steps.find(
      (s: WorkflowStepTraceEntry) => {
        return s.componentId === "slack-1";
      },
    );
    expect(slackStep?.isDryRunSimulated).toBe(true);
    expect(slackStep?.argumentValues?.["text"]).toBe("Deploy in PRODUCTION");
  });
});

describe("Strict unresolved variable handling", () => {
  test("fails the run when failOnUnresolvedReferences is true and a {{...}} token does not resolve", async () => {
    const graph: JSONObject = {
      nodes: [
        makeGraphNode({
          reactFlowId: "n1",
          stepId: "manual-1",
          metadataId: ComponentID.Manual,
          componentType: ComponentType.Trigger,
          title: "Manual",
          args: {},
          inPorts: [],
          outPorts: [{ id: "success", title: "Execute", description: "" }],
        }),
        makeGraphNode({
          reactFlowId: "n2",
          stepId: "transform-1",
          metadataId: ComponentID.TransformData,
          componentType: ComponentType.Component,
          title: "Transform Data",
          args: {
            operation: TransformOperation.Trim,
            input: "Hello {{local.variables.missingVar}}",
          },
        }),
      ],
      edges: [
        {
          id: "e1",
          source: "n1",
          sourceHandle: "success",
          target: "n2",
          targetHandle: "in",
        },
      ],
    };

    jest
      .spyOn(WorkflowService as never, "findOneById")
      .mockResolvedValue(makeWorkflow(graph) as never);

    await new RunWorkflow().runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 5_000,
      failOnUnresolvedReferences: true,
    });

    const saved: Record<string, unknown> = lastLogUpdate();
    expect(saved["workflowStatus"]).toBe(WorkflowStatus.Error);
    expect(String(saved["logs"] || "")).toContain("local.variables.missingVar");
  });
});

describe("Pinned upstream step outputs for single-step testing", () => {
  test("seeds upstream returnValues so an isolated downstream step resolves upstream references", async () => {
    const graph: JSONObject = {
      nodes: [
        makeGraphNode({
          reactFlowId: "n1",
          stepId: "api-get-1",
          metadataId: ComponentID.ApiGet,
          componentType: ComponentType.Component,
          title: "API Get",
          args: {},
        }),
        makeGraphNode({
          reactFlowId: "n2",
          stepId: "transform-1",
          metadataId: ComponentID.TransformData,
          componentType: ComponentType.Component,
          title: "Transform Data",
          args: {
            operation: TransformOperation.Uppercase,
            input: "{{local.components.api-get-1.returnValues.severity}}",
          },
        }),
      ],
      edges: [
        {
          id: "e1",
          source: "n1",
          sourceHandle: "success",
          target: "n2",
          targetHandle: "in",
        },
      ],
    };

    jest
      .spyOn(WorkflowService as never, "findOneById")
      .mockResolvedValue(makeWorkflow(graph) as never);

    await new RunWorkflow().runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 5_000,
      runOnlyComponentId: "transform-1",
      pinnedStepOutputs: {
        "api-get-1": { severity: "critical" },
      },
    });

    const saved: Record<string, unknown> = lastLogUpdate();
    expect(saved["workflowStatus"]).toBe(WorkflowStatus.Success);
    const trace: WorkflowStepTrace | null = parseTrace(saved["stepTrace"]);
    expect(trace?.steps).toHaveLength(1);
    expect(trace?.steps[0]?.returnValues?.["result"]).toBe("CRITICAL");
  });

  test("RunStepAPI.parsePinnedStepOutputs normalizes flat and wrapped shapes and rejects invalid inputs", () => {
    expect(RunStepAPI.parsePinnedStepOutputs(undefined)).toBeUndefined();
    expect(RunStepAPI.parsePinnedStepOutputs({})).toBeUndefined();
    expect(
      RunStepAPI.parsePinnedStepOutputs({
        "step-1": { status: 200 },
        "step-2": { returnValues: { ok: true } },
      }),
    ).toEqual({
      "step-1": { status: 200 },
      "step-2": { ok: true },
    });

    expect(() => {
      RunStepAPI.parsePinnedStepOutputs(["not-an-object"]);
    }).toThrow(/must be a JSON object/i);

    const tooMany: JSONObject = {};
    for (let i: number = 0; i < 51; i++) {
      tooMany[`step-${i}`] = { x: i };
    }
    expect(() => {
      RunStepAPI.parsePinnedStepOutputs(tooMany);
    }).toThrow(/at most 50/i);
  });
});

describe("Shared Runbook global variable cross-lookup in Workflows", () => {
  test("resolves global RunbookVariable values and redacts secrets in workflow logs", async () => {
    const plainRbVar: RunbookVariable = new RunbookVariable();
    plainRbVar.name = "CLUSTER_REGION";
    plainRbVar.isSecret = false;
    plainRbVar.value = "eu-west-1";

    const secretRbVar: RunbookVariable = new RunbookVariable();
    secretRbVar.name = "SHARED_TOKEN";
    secretRbVar.isSecret = true;
    secretRbVar.secretValue = "super-secret-runbook-token-999";

    jest
      .spyOn(RunbookVariableService as never, "findBy")
      .mockResolvedValue([plainRbVar, secretRbVar] as never);

    const graph: JSONObject = {
      nodes: [
        makeGraphNode({
          reactFlowId: "n1",
          stepId: "manual-1",
          metadataId: ComponentID.Manual,
          componentType: ComponentType.Trigger,
          title: "Manual",
          args: {},
          inPorts: [],
          outPorts: [{ id: "success", title: "Execute", description: "" }],
        }),
        makeGraphNode({
          reactFlowId: "n2",
          stepId: "transform-1",
          metadataId: ComponentID.TransformData,
          componentType: ComponentType.Component,
          title: "Transform Data",
          args: {
            operation: TransformOperation.Trim,
            input:
              "{{global.variables.CLUSTER_REGION}}:{{global.variables.SHARED_TOKEN}}",
          },
        }),
      ],
      edges: [
        {
          id: "e1",
          source: "n1",
          sourceHandle: "success",
          target: "n2",
          targetHandle: "in",
        },
      ],
    };

    jest
      .spyOn(WorkflowService as never, "findOneById")
      .mockResolvedValue(makeWorkflow(graph) as never);

    await new RunWorkflow().runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 5_000,
    });

    const saved: Record<string, unknown> = lastLogUpdate();
    expect(saved["workflowStatus"]).toBe(WorkflowStatus.Success);
    const logsText: string = String(saved["logs"] || "");
    expect(logsText).not.toContain("super-secret-runbook-token-999");

    const trace: WorkflowStepTrace | null = parseTrace(saved["stepTrace"]);
    const result: string = String(
      trace?.steps.find((s: WorkflowStepTraceEntry) => {
        return s.componentId === "transform-1";
      })?.returnValues?.["result"] || "",
    );
    expect(result).toContain("eu-west-1");
    expect(result).toContain(WORKFLOW_LOG_REDACTED_VALUE);
    expect(result).not.toContain("super-secret-runbook-token-999");
  });
});

describe("ActiveAutomationsUtil", () => {
  test("detects workflows whose trigger node belongs to an entity", () => {
    const incidentGraph: JSONObject = {
      nodes: [
        {
          id: "n1",
          data: {
            componentType: ComponentType.Trigger,
            metadataId: "incident-on-create",
          },
        },
      ],
    };
    const manualGraph: JSONObject = {
      nodes: [
        {
          id: "n1",
          data: {
            componentType: ComponentType.Trigger,
            metadataId: ComponentID.Manual,
          },
        },
      ],
    };

    expect(getWorkflowTriggerMetadataId(incidentGraph)).toBe(
      "incident-on-create",
    );
    expect(
      doesWorkflowTriggerForEntity(
        incidentGraph,
        ActiveAutomationEntityType.Incident,
      ),
    ).toBe(true);
    expect(
      doesWorkflowTriggerForEntity(
        incidentGraph,
        ActiveAutomationEntityType.Alert,
      ),
    ).toBe(false);
    expect(
      doesWorkflowTriggerForEntity(
        manualGraph,
        ActiveAutomationEntityType.Incident,
      ),
    ).toBe(false);
  });
});

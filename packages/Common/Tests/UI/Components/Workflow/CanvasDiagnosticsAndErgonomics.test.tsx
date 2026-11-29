import {
  buildNodeExecutionOverlays,
  WorkflowNodeExecutionOverlay,
  WorkflowNodeExecutionStatus,
} from "../../../../UI/Components/Workflow/GraphLintSummary";
import JsonBodyEditor from "../../../../UI/Components/Workflow/JsonBodyEditor";
import { autoLayoutWorkflowNodes } from "../../../../UI/Components/Workflow/NodePlacement";
import Dictionary from "../../../../Types/Dictionary";
import {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "../../../../Types/Workflow/Component";
import {
  WorkflowStepStatus,
  WorkflowStepTrace,
} from "../../../../Types/Workflow/StepTrace";
import { describe, expect, jest, test } from "@jest/globals";
import { fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import { Edge, Node } from "reactflow";

function makeNode(
  id: string,
  componentId: string,
  componentType: ComponentType = ComponentType.Component,
): Node {
  const data: NodeDataProp = {
    id: componentId,
    metadataId: componentId,
    componentType,
    nodeType: NodeType.Node,
    arguments: {},
    returnValues: {},
    error: "",
    internalId: id,
    metadata: {
      id: componentId,
      title: componentId,
      description: "",
      iconProp: "" as never,
      componentType,
      arguments: [],
      returnValues: [],
      inPorts: [],
      outPorts: [],
      category: "Utils",
    },
  };

  return {
    id,
    type: "node",
    position: { x: 0, y: 0 },
    data,
  };
}

describe("buildNodeExecutionOverlays", () => {
  test("maps passed, simulated, failed, and skipped steps onto canvas node IDs", () => {
    const nodes: Array<Node> = [
      makeNode("n1", "manual-1", ComponentType.Trigger),
      makeNode("n2", "transform-1"),
      makeNode("n3", "slack-1"),
      makeNode("n4", "api-1"),
      makeNode("n5", "never-reached-1"),
    ];

    const trace: WorkflowStepTrace = {
      version: 1,
      isDryRun: true,
      steps: [
        {
          componentId: "manual-1",
          metadataId: "manual",
          title: "Manual",
          status: WorkflowStepStatus.Success,
          startedAt: "2026-05-01T00:00:00.000Z",
          completedAt: "2026-05-01T00:00:00.005Z",
          durationInMs: 5,
          argumentValues: {},
          returnValues: {},
          executedPort: null,
        },
        {
          componentId: "transform-1",
          metadataId: "transform-data",
          title: "Transform Data",
          status: WorkflowStepStatus.Success,
          startedAt: "2026-05-01T00:00:00.005Z",
          completedAt: "2026-05-01T00:00:00.017Z",
          durationInMs: 12,
          argumentValues: {},
          returnValues: {},
          executedPort: null,
        },
        {
          componentId: "slack-1",
          metadataId: "slack-send-message-to-channel",
          title: "Slack",
          status: WorkflowStepStatus.Success,
          isDryRunSimulated: true,
          startedAt: "2026-05-01T00:00:00.017Z",
          completedAt: "2026-05-01T00:00:00.019Z",
          durationInMs: 2,
          argumentValues: {},
          returnValues: {},
          executedPort: null,
        },
        {
          componentId: "api-1",
          metadataId: "api-post",
          title: "API Post",
          status: WorkflowStepStatus.Error,
          errorMessage: "HTTP 500",
          startedAt: "2026-05-01T00:00:00.019Z",
          completedAt: "2026-05-01T00:00:00.119Z",
          durationInMs: 100,
          argumentValues: {},
          returnValues: {},
          executedPort: null,
        },
      ],
    };

    const overlays: Dictionary<WorkflowNodeExecutionOverlay> =
      buildNodeExecutionOverlays({ trace, nodes });

    expect(overlays["n1"]?.status).toBe(WorkflowNodeExecutionStatus.Passed);
    expect(overlays["n1"]?.durationInMs).toBe(5);
    expect(overlays["n2"]?.status).toBe(WorkflowNodeExecutionStatus.Passed);
    expect(overlays["n3"]?.status).toBe(WorkflowNodeExecutionStatus.Simulated);
    expect(overlays["n4"]?.status).toBe(WorkflowNodeExecutionStatus.Failed);
    expect(overlays["n4"]?.errorMessage).toBe("HTTP 500");
    expect(overlays["n5"]?.status).toBe(WorkflowNodeExecutionStatus.Skipped);
  });

  test("does not mark unexecuted steps as skipped during a single-step test trace", () => {
    const nodes: Array<Node> = [
      makeNode("n1", "manual-1", ComponentType.Trigger),
      makeNode("n2", "transform-1"),
    ];
    const trace: WorkflowStepTrace = {
      version: 1,
      singleStepComponentId: "transform-1",
      steps: [
        {
          componentId: "transform-1",
          metadataId: "transform-data",
          title: "Transform Data",
          status: WorkflowStepStatus.Success,
          startedAt: "2026-05-01T00:00:00.000Z",
          completedAt: "2026-05-01T00:00:00.008Z",
          durationInMs: 8,
          argumentValues: {},
          returnValues: {},
          executedPort: null,
        },
      ],
    };

    const overlays: Dictionary<WorkflowNodeExecutionOverlay> =
      buildNodeExecutionOverlays({ trace, nodes });

    expect(overlays["n1"]).toBeUndefined();
    expect(overlays["n2"]?.status).toBe(WorkflowNodeExecutionStatus.Passed);
  });
});

describe("autoLayoutWorkflowNodes", () => {
  test("arranges connected triggers above downstream branches and places disconnected steps below", () => {
    const nodes: Array<Node> = [
      makeNode("trigger", "manual-1", ComponentType.Trigger),
      makeNode("branchA", "slack-1"),
      makeNode("branchB", "teams-1"),
      makeNode("orphan", "log-1"),
    ];
    const edges: Array<Edge> = [
      { id: "e1", source: "trigger", target: "branchA" },
      { id: "e2", source: "trigger", target: "branchB" },
    ];

    const laidOut: Array<Node> = autoLayoutWorkflowNodes(nodes, edges);
    const byId: Map<string, Node> = new Map<string, Node>(
      laidOut.map((n: Node): [string, Node] => {
        return [n.id, n];
      }),
    );

    const triggerPos: { x: number; y: number } = byId.get("trigger")!.position;
    const branchAPos: { x: number; y: number } = byId.get("branchA")!.position;
    const branchBPos: { x: number; y: number } = byId.get("branchB")!.position;
    const orphanPos: { x: number; y: number } = byId.get("orphan")!.position;

    expect(triggerPos.y).toBeLessThan(branchAPos.y);
    expect(branchAPos.y).toBe(branchBPos.y);
    expect(branchAPos.x).not.toBe(branchBPos.x);
    expect(orphanPos.y).toBeGreaterThan(branchAPos.y);
  });
});

describe("JsonBodyEditor", () => {
  test("opens in raw JSON mode by default and toggles cleanly to Key-Value Builder for flat objects", () => {
    const onChange: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <JsonBodyEditor
        argumentId="request-body"
        argumentName="Request Body"
        allowJSON5={false}
        initialValue={'{"service":"checkout","severity":"high"}'}
        onChange={onChange as unknown as (value: string) => void}
      />,
    );

    const toggleButton: HTMLElement = screen.getByTestId(
      "workflow-argument-request-body-json-mode-toggle",
    );
    expect(toggleButton.textContent).toContain("Key-Value Builder");
    fireEvent.click(toggleButton);

    // Key-Value builder switches the button text to "Edit as JSON".
    expect(toggleButton.textContent).toContain("Edit as JSON");
  });

  test("explains why Key-Value Builder is unavailable for nested JSON objects", () => {
    render(
      <JsonBodyEditor
        argumentId="nested-body"
        argumentName="Nested Body"
        allowJSON5={false}
        initialValue={'{"nested":{"a":1}}'}
        onChange={jest.fn() as unknown as (value: string) => void}
      />,
    );

    const toggleButton: HTMLElement = screen.getByTestId(
      "workflow-argument-nested-body-json-mode-toggle",
    );
    fireEvent.click(toggleButton);

    expect(
      screen.getByText(/nested objects, arrays, or a template expression/i),
    ).toBeTruthy();
  });
});

import { PillTone } from "../../../../UI/Components/Pill/PillTone";
import {
  WorkflowCanvasActions,
  WorkflowCanvasActionsContext,
} from "../../../../UI/Components/Workflow/WorkflowCanvasActions";
import WorkflowEdge, {
  WorkflowEdgeData,
  WorkflowEdgePresentation,
  getWorkflowEdgePresentation,
} from "../../../../UI/Components/Workflow/WorkflowEdge";
import { WorkflowViewOnlyContext } from "../../../../UI/Components/Workflow/WorkflowViewOnly";
import IconProp from "../../../../Types/Icon/IconProp";
import ComponentMetadata, {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "../../../../Types/Workflow/Component";
import ComponentID from "../../../../Types/Workflow/ComponentID";
import { SWITCH_ARGUMENT_IDS } from "../../../../Types/Workflow/Components/Switch";
import getJestMockFunction from "../../../MockType";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, { ReactElement, ReactNode } from "react";
import ReactDOM from "react-dom";
import { EdgeProps, Node, Position } from "reactflow";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("reactflow", () => {
  const actual: typeof import("reactflow") = jest.requireActual(
    "reactflow",
  ) as typeof import("reactflow");

  return {
    ...actual,
    __esModule: true,
    BaseEdge: (props: {
      id?: string;
      path: string;
      style?: React.CSSProperties;
    }): ReactElement => {
      return (
        <path
          data-testid={`base-edge-${props.id || ""}`}
          d={props.path}
          style={props.style}
        />
      );
    },
    EdgeLabelRenderer: (props: { children: ReactNode }): ReactElement => {
      return ReactDOM.createPortal(
        <div data-testid="edge-label-renderer">{props.children}</div>,
        document.body,
      );
    },
    getSmoothStepPath: (): [string, number, number] => {
      return ["M0,0 L100,100", 50, 50];
    },
  };
});

jest.mock("../../../../UI/Components/Tooltip/Tooltip", () => {
  return {
    __esModule: true,
    default: (props: { text?: string; children: ReactElement }) => {
      return (
        <span data-testid="tooltip" data-tooltip-text={props.text || ""}>
          {props.children}
        </span>
      );
    },
  };
});

const makeSourceNode: (
  metadata: Partial<ComponentMetadata>,
  args?: Record<string, unknown>,
) => Node<NodeDataProp> = (
  metadata: Partial<ComponentMetadata>,
  args: Record<string, unknown> = {},
): Node<NodeDataProp> => {
  const fullMetadata: ComponentMetadata = {
    id: metadata.id || "step",
    title: metadata.title || "Step",
    description: "",
    category: "Utils",
    iconProp: IconProp.Bolt,
    componentType: ComponentType.Component,
    arguments: [],
    returnValues: [],
    inPorts: [{ id: "in", title: "In", description: "" }],
    outPorts: [{ id: "out", title: "Out", description: "" }],
    ...metadata,
  };

  return {
    id: "source-node-1",
    type: "node",
    position: { x: 0, y: 0 },
    data: {
      id: `${fullMetadata.id}-1`,
      internalId: "runner-1",
      nodeType: NodeType.Node,
      componentType: fullMetadata.componentType,
      metadataId: fullMetadata.id,
      metadata: fullMetadata,
      error: "",
      arguments: args as NodeDataProp["arguments"],
      returnValues: {},
    },
  };
};

const makeEdgeProps: (
  overrides?: Partial<EdgeProps<WorkflowEdgeData>>,
) => EdgeProps<WorkflowEdgeData> = (
  overrides: Partial<EdgeProps<WorkflowEdgeData>> = {},
): EdgeProps<WorkflowEdgeData> => {
  return {
    id: "edge-1",
    source: "n1",
    target: "n2",
    sourceX: 0,
    sourceY: 0,
    targetX: 100,
    targetY: 100,
    sourcePosition: Position.Bottom,
    targetPosition: Position.Top,
    selected: false,
    ...overrides,
  } as EdgeProps<WorkflowEdgeData>;
};

afterEach(() => {
  cleanup();
});

describe("getWorkflowEdgePresentation", () => {
  test("keeps single-output steps plain and unlabeled", () => {
    const logNode: Node<NodeDataProp> = makeSourceNode({
      id: "log",
      outPorts: [{ id: "out", title: "Out", description: "" }],
    });

    const presentation: WorkflowEdgePresentation = getWorkflowEdgePresentation({
      sourceNode: logNode,
      sourceHandle: "out",
      selected: false,
    });

    expect(presentation.kind).toBe("default");
    expect(presentation.label).toBeNull();
    expect(presentation.strokeDasharray).toBeUndefined();
  });

  test("derives emerald Yes and slate No styling for If / Else branches", () => {
    const ifElseNode: Node<NodeDataProp> = makeSourceNode({
      id: ComponentID.IfElse,
      outPorts: [
        { id: "yes", title: "Yes", description: "" },
        { id: "no", title: "No", description: "" },
      ],
    });

    const yesEdge: WorkflowEdgePresentation = getWorkflowEdgePresentation({
      sourceNode: ifElseNode,
      sourceHandle: "yes",
    });
    expect(yesEdge).toMatchObject({
      kind: "yes",
      label: "Yes",
      isLabelFromSettings: false,
      pillTone: PillTone.Success,
      stroke: "#10b981",
    });
    expect(yesEdge.strokeDasharray).toBeUndefined();

    const noEdge: WorkflowEdgePresentation = getWorkflowEdgePresentation({
      sourceNode: ifElseNode,
      sourceHandle: "no",
    });
    expect(noEdge).toMatchObject({
      kind: "no",
      label: "No",
      isLabelFromSettings: false,
      pillTone: PillTone.Neutral,
      stroke: "#64748b",
    });
  });

  test("derives rose dashed Error styling and emerald Success styling for multi-port steps", () => {
    const apiNode: Node<NodeDataProp> = makeSourceNode({
      id: ComponentID.ApiGet,
      outPorts: [
        { id: "success", title: "Success", description: "" },
        { id: "error", title: "Error", description: "" },
      ],
    });

    const errorEdge: WorkflowEdgePresentation = getWorkflowEdgePresentation({
      sourceNode: apiNode,
      sourceHandle: "error",
    });
    expect(errorEdge).toMatchObject({
      kind: "error",
      label: "Error",
      pillTone: PillTone.Danger,
      stroke: "#e11d48",
      strokeDasharray: "6 4",
    });

    const successEdge: WorkflowEdgePresentation = getWorkflowEdgePresentation({
      sourceNode: apiNode,
      sourceHandle: "success",
    });
    expect(successEdge).toMatchObject({
      kind: "success",
      label: "Success",
      pillTone: PillTone.Success,
      stroke: "#10b981",
    });
  });

  test("preserves custom Switch / Case labels as user content and keeps Default translatable", () => {
    const switchNode: Node<NodeDataProp> = makeSourceNode(
      {
        id: ComponentID.Switch,
        outPorts: [{ id: "default", title: "Default", description: "" }],
      },
      {
        [SWITCH_ARGUMENT_IDS.cases]: [
          {
            id: "case-1",
            comparison: "==",
            value: "Severity P1",
            compareAs: "text",
          },
        ],
      },
    );

    const caseEdge: WorkflowEdgePresentation = getWorkflowEdgePresentation({
      sourceNode: switchNode,
      sourceHandle: "case-1",
    });
    expect(caseEdge).toMatchObject({
      kind: "case",
      label: "Severity P1",
      isLabelFromSettings: true,
      pillTone: PillTone.Info,
    });

    const defaultEdge: WorkflowEdgePresentation = getWorkflowEdgePresentation({
      sourceNode: switchNode,
      sourceHandle: "default",
    });
    expect(defaultEdge).toMatchObject({
      kind: "branch",
      label: "Default",
      isLabelFromSettings: false,
      pillTone: PillTone.Neutral,
    });
  });
});

describe("WorkflowEdge component", () => {
  const makeActions: (
    overrides?: Partial<WorkflowCanvasActions>,
  ) => WorkflowCanvasActions = (
    overrides: Partial<WorkflowCanvasActions> = {},
  ): WorkflowCanvasActions => {
    return {
      onConfigureNode: getJestMockFunction(),
      onDuplicateNode: getJestMockFunction(),
      onDeleteNode: getJestMockFunction(),
      onSpliceEdge: getJestMockFunction(),
      ...overrides,
    };
  };

  test("renders branch pill label and midpoint + splice button that invokes onSpliceEdge", () => {
    const actions: WorkflowCanvasActions = makeActions();
    const presentation: WorkflowEdgePresentation = {
      kind: "error",
      label: "Error",
      isLabelFromSettings: false,
      pillTone: PillTone.Danger,
      stroke: "#e11d48",
      strokeDasharray: "6 4",
    };

    render(
      <WorkflowCanvasActionsContext.Provider value={actions}>
        <svg>
          <WorkflowEdge
            {...makeEdgeProps({
              id: "edge-err",
              data: { presentation },
            })}
          />
        </svg>
      </WorkflowCanvasActionsContext.Provider>,
    );

    const pill: HTMLElement = screen.getByTestId(
      "workflow-edge-label-edge-err",
    );
    expect(pill).toHaveTextContent("Error");
    expect(pill).toHaveAttribute("data-tone", "danger");

    const baseEdge: HTMLElement = screen.getByTestId("base-edge-edge-err");
    expect(baseEdge.style.strokeDasharray).toBe("6 4");

    const spliceButton: HTMLElement = screen.getByTestId(
      "workflow-edge-splice-edge-err",
    );
    expect(spliceButton.tagName).toBe("BUTTON");
    expect(spliceButton).toHaveAttribute("type", "button");
    expect(spliceButton).toHaveAttribute("aria-label", "Insert step");

    fireEvent.click(spliceButton);
    expect(actions.onSpliceEdge).toHaveBeenCalledWith("edge-err");
  });

  test("omits branch pill for default unlabeled edges and hides splice button in view-only mode", () => {
    const actions: WorkflowCanvasActions = makeActions();

    render(
      <WorkflowViewOnlyContext.Provider value={true}>
        <WorkflowCanvasActionsContext.Provider value={actions}>
          <svg>
            <WorkflowEdge {...makeEdgeProps({ id: "edge-plain" })} />
          </svg>
        </WorkflowCanvasActionsContext.Provider>
      </WorkflowViewOnlyContext.Provider>,
    );

    expect(
      screen.queryByTestId("workflow-edge-label-edge-plain"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("workflow-edge-splice-edge-plain"),
    ).not.toBeInTheDocument();
  });
});

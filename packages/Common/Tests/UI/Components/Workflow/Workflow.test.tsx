import {
  WorkflowCanvasActions,
  WorkflowCanvasActionsContext,
} from "../../../../UI/Components/Workflow/WorkflowCanvasActions";
import Workflow, {
  ComponentProps as WorkflowProps,
  getPlaceholderTriggerNode,
} from "../../../../UI/Components/Workflow/Workflow";
import { ComponentProps as PickerProps } from "../../../../UI/Components/Workflow/ComponentsModal";
import { ComponentProps as SettingsProps } from "../../../../UI/Components/Workflow/ComponentSettingsModal";
import { ComponentProps as RunProps } from "../../../../UI/Components/Workflow/RunModal";
import { WorkflowNodeRenderData } from "../../../../UI/Components/Workflow/GraphLintSummary";
import { NEW_NODE_HEIGHT_ESTIMATE } from "../../../../UI/Components/Workflow/NodePlacement";
import ComponentMetadata, {
  ComponentInputType,
  ComponentType,
  NodeDataProp,
  NodeType,
} from "../../../../Types/Workflow/Component";
import IconProp from "../../../../Types/Icon/IconProp";
import ObjectID from "../../../../Types/ObjectID";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import React, { ReactElement } from "react";
import { Edge, Node, ReactFlowInstance, ReactFlowProps } from "reactflow";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
} from "@testing-library/react";
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * These tests exercise the builder's wiring, including ReactFlow's real state
 * hooks and graph helpers. Only its browser renderer and the three modal
 * boundaries are replaced: jsdom cannot measure the canvas, and form field
 * validation is covered in the modal suites. Clicks travel through ReactFlow's
 * node-click event, matching the production canvas's settings entry point.
 *
 * The stand-in canvas draws each step the way react-flow's own node wrapper
 * does as far as these tests care: a focusable element with the class
 * react-flow__node and the node's id in data-id, inside a wrapper that carries
 * the builder's own props (onKeyDown among them).
 */
let mockFlowProps: ReactFlowProps | null = null;
// What the canvas's zoom controls were handed (react-flow's Controls).
let mockControlsProps: { showInteractive?: boolean | undefined } | null = null;
let mockSettingsProps: SettingsProps | null = null;
// Every render of either picker, in order.
let mockPickerProps: Array<PickerProps> = [];
const mockSetCenter: MockFunction = getJestMockFunction();
const mockSetViewport: MockFunction = getJestMockFunction();
const mockGetViewport: MockFunction = getJestMockFunction();
const mockGetZoom: MockFunction = getJestMockFunction();
const mockScreenToFlowPosition: MockFunction = getJestMockFunction();
let mockCanvasActions: WorkflowCanvasActions | null = null;

jest.mock("reactflow", () => {
  const actual: typeof import("reactflow") = jest.requireActual(
    "reactflow",
  ) as typeof import("reactflow");

  /*
   * The zoom controls, drawn inside the canvas as react-flow draws them, so
   * what they are handed is seen; the canvas's other children read
   * react-flow's store, which this stand-in has none of.
   */
  const MockControls: (props: {
    showInteractive?: boolean | undefined;
  }) => null = (props: { showInteractive?: boolean | undefined }): null => {
    mockControlsProps = { showInteractive: props.showInteractive };
    return null;
  };

  return {
    ...actual,
    __esModule: true,
    default: (props: ReactFlowProps): ReactElement => {
      mockFlowProps = props;
      mockCanvasActions = React.useContext(WorkflowCanvasActionsContext);

      React.useEffect(() => {
        props.onInit?.({
          setCenter: mockSetCenter,
          setViewport: mockSetViewport,
          getViewport: mockGetViewport,
          getZoom: mockGetZoom,
          screenToFlowPosition: mockScreenToFlowPosition,
        } as unknown as ReactFlowInstance);
      }, []);

      return (
        <div
          data-testid="workflow-canvas"
          className="react-flow__pane"
          onKeyDown={props.onKeyDown}
          onKeyUp={props.onKeyUp}
        >
          {(props.nodes || []).map((node: Node): ReactElement => {
            const data: NodeDataProp = node.data as NodeDataProp;

            return (
              <div
                role="button"
                tabIndex={0}
                key={node.id}
                className="react-flow__node"
                data-id={node.id}
                data-testid={`workflow-node-${node.id}`}
                onClick={(event: React.MouseEvent<HTMLDivElement>) => {
                  props.onNodeClick?.(event, node);
                }}
              >
                {data.id || "Add trigger"}
              </div>
            );
          })}
          {React.Children.toArray(props.children).filter(
            (child: React.ReactNode): boolean => {
              return React.isValidElement(child) && child.type === MockControls;
            },
          )}
        </div>
      );
    },
    Background: (): null => {
      return null;
    },
    Controls: MockControls,
    MiniMap: (): null => {
      return null;
    },
  };
});

jest.mock("../../../../UI/Components/Workflow/Component", () => {
  return {
    __esModule: true,
    default: (): null => {
      return null;
    },
  };
});

jest.mock("../../../../UI/Components/Workflow/Utils", () => {
  return {
    loadComponentsAndCategories: () => {
      return {
        components: [ACTION_METADATA, TRIGGER_METADATA],
        categories: [
          {
            name: "General",
            description: "Workflow building blocks",
            icon: IconProp.Bolt,
          },
        ],
      };
    },
  };
});

jest.mock("../../../../UI/Components/Workflow/ComponentsModal", () => {
  return {
    __esModule: true,
    default: (props: PickerProps): ReactElement => {
      mockPickerProps.push(props);

      return (
        <div data-testid={`picker-${props.componentsType}`}>
          {props.components.map((metadata: ComponentMetadata): ReactElement => {
            return (
              <button
                type="button"
                key={metadata.id}
                onClick={() => {
                  props.onComponentClick(metadata);
                }}
              >
                Choose {metadata.title}
              </button>
            );
          })}
          <button type="button" onClick={props.onCloseModal}>
            Close picker
          </button>
        </div>
      );
    },
  };
});

jest.mock("../../../../UI/Components/Workflow/ComponentSettingsModal", () => {
  return {
    __esModule: true,
    default: (props: SettingsProps): ReactElement => {
      mockSettingsProps = props;
      const [draft, setDraft] = React.useState<NodeDataProp>(props.component);

      return (
        <div data-testid="step-settings">
          <span data-testid="settings-step-id">{props.component.id}</span>
          <input
            aria-label="Step message"
            value={String(draft.arguments?.["message"] || "")}
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              setDraft({
                ...draft,
                arguments: {
                  ...draft.arguments,
                  message: event.target.value,
                },
              });
            }}
          />
          <button
            type="button"
            onClick={() => {
              props.onSave(draft);
            }}
          >
            Save settings
          </button>
          <button type="button" onClick={props.onClose}>
            Close settings
          </button>
          <button
            type="button"
            onClick={() => {
              props.onDelete(props.component);
              props.onClose();
            }}
          >
            Delete step
          </button>
          {props.onRunStep && (
            <button
              type="button"
              onClick={() => {
                props.onRunStep?.(draft);
              }}
            >
              Run this step
            </button>
          )}
        </div>
      );
    },
  };
});

jest.mock("../../../../UI/Components/Workflow/RunModal", () => {
  return {
    __esModule: true,
    default: (props: RunProps): ReactElement => {
      return (
        <div data-testid="run-workflow-modal">
          <span data-testid="run-trigger-id">{props.trigger.id}</span>
          <button type="button" onClick={props.onClose}>
            Close run
          </button>
          {props.onAddTrigger ? (
            <button type="button" onClick={props.onAddTrigger}>
              Add Trigger from the run panel
            </button>
          ) : null}
          <button
            type="button"
            onClick={() => {
              props.onRun(props.trigger);
            }}
          >
            Confirm run
          </button>
        </div>
      );
    },
  };
});

const ACTION_METADATA: ComponentMetadata = {
  id: "write-log",
  title: "Write a log message",
  description: "Write a message to the workflow log.",
  category: "General",
  iconProp: IconProp.Bolt,
  componentType: ComponentType.Component,
  arguments: [
    {
      id: "message",
      name: "Message",
      description: "The message to log.",
      required: true,
      type: ComponentInputType.Text,
    },
  ],
  returnValues: [],
  inPorts: [{ id: "in", title: "In", description: "Start this step." }],
  outPorts: [{ id: "out", title: "Out", description: "Continue." }],
};

const TRIGGER_METADATA: ComponentMetadata = {
  ...ACTION_METADATA,
  id: "manual-trigger",
  title: "Manual trigger",
  description: "Start this workflow manually.",
  componentType: ComponentType.Trigger,
  arguments: [],
  inPorts: [],
};

type MakeNodeFunction = (
  metadata: ComponentMetadata,
  number?: number,
) => Node<NodeDataProp>;

const makeNode: MakeNodeFunction = (
  metadata: ComponentMetadata,
  number: number = 1,
): Node<NodeDataProp> => {
  return {
    id: `canvas-${metadata.id}-${number}`,
    type: "node",
    position: { x: 160, y: number * 240 },
    data: {
      id: `${metadata.id}-${number}`,
      internalId: `runner-${metadata.id}-${number}`,
      nodeType: NodeType.Node,
      componentType: metadata.componentType,
      metadataId: metadata.id,
      metadata: metadata,
      error: "",
      arguments: {},
      returnValues: {},
    },
  };
};

interface BuilderHarness {
  view: RenderResult;
  props: WorkflowProps;
  onUpdated: MockFunction;
  onPickerUpdate: MockFunction;
  onRunUpdate: MockFunction;
  onRun: MockFunction;
  onLint: MockFunction;
}

type RenderBuilderFunction = (
  overrides?: Partial<WorkflowProps>,
) => BuilderHarness;

const renderBuilder: RenderBuilderFunction = (
  overrides: Partial<WorkflowProps> = {},
): BuilderHarness => {
  const onUpdated: MockFunction = getJestMockFunction();
  const onPickerUpdate: MockFunction = getJestMockFunction();
  const onRunUpdate: MockFunction = getJestMockFunction();
  const onRun: MockFunction = getJestMockFunction();
  const onLint: MockFunction = getJestMockFunction();
  const props: WorkflowProps = {
    initialNodes: [makeNode(TRIGGER_METADATA)],
    initialEdges: [],
    workflowId: new ObjectID("11111111-1111-4111-8111-111111111111"),
    showComponentsPickerModal: false,
    showRunModal: false,
    onWorkflowUpdated: onUpdated,
    onComponentPickerModalUpdate: onPickerUpdate,
    onRunModalUpdate: onRunUpdate,
    onRun: onRun,
    onLintResultChange: onLint,
    ...overrides,
  };

  return {
    view: render(<Workflow {...props} />),
    props: props,
    onUpdated: onUpdated,
    onPickerUpdate: onPickerUpdate,
    onRunUpdate: onRunUpdate,
    onRun: onRun,
    onLint: onLint,
  };
};

type GetRenderedNodesFunction = () => Array<Node<WorkflowNodeRenderData>>;

const getRenderedNodes: GetRenderedNodesFunction = (): Array<
  Node<WorkflowNodeRenderData>
> => {
  return (mockFlowProps?.nodes || []) as Array<Node<WorkflowNodeRenderData>>;
};

type GetStoredNodesFunction = (
  harness: BuilderHarness,
) => Array<Node<WorkflowNodeRenderData>>;

const getStoredNodes: GetStoredNodesFunction = (
  harness: BuilderHarness,
): Array<Node<WorkflowNodeRenderData>> => {
  const calls: Array<Array<unknown>> = harness.onUpdated.mock.calls;
  return calls[calls.length - 1]?.[0] as Array<Node<WorkflowNodeRenderData>>;
};

type FindRenderedNodeFunction = (
  componentId: string,
) => Node<WorkflowNodeRenderData>;

const findRenderedNode: FindRenderedNodeFunction = (
  componentId: string,
): Node<WorkflowNodeRenderData> => {
  const node: Node<WorkflowNodeRenderData> | undefined =
    getRenderedNodes().find((candidate: Node<WorkflowNodeRenderData>) => {
      return candidate.data.id === componentId;
    });

  if (!node) {
    throw new Error(`Expected ${componentId} on the workflow canvas.`);
  }

  return node;
};

type GetNodeElementFunction = (componentId: string) => HTMLElement;

const getNodeElement: GetNodeElementFunction = (
  componentId: string,
): HTMLElement => {
  return screen.getByTestId(
    `workflow-node-${findRenderedNode(componentId).id}`,
  );
};

type GetSettingsPropsFunction = () => SettingsProps;

const getSettingsProps: GetSettingsPropsFunction = (): SettingsProps => {
  if (!mockSettingsProps) {
    throw new Error("Expected step settings to have opened.");
  }

  return mockSettingsProps;
};

type OpenPickerFunction = (harness: BuilderHarness) => void;

const openPicker: OpenPickerFunction = (harness: BuilderHarness): void => {
  harness.view.rerender(
    <Workflow {...harness.props} showComponentsPickerModal={false} />,
  );
  harness.view.rerender(
    <Workflow {...harness.props} showComponentsPickerModal={true} />,
  );
};

type ChooseActionFunction = () => void;

const chooseAction: ChooseActionFunction = (): void => {
  fireEvent.click(
    screen.getByRole("button", { name: `Choose ${ACTION_METADATA.title}` }),
  );
};

type AddActionFunction = (harness: BuilderHarness) => void;

const addAction: AddActionFunction = (harness: BuilderHarness): void => {
  openPicker(harness);
  chooseAction();
};

type SetCanvasSizeFunction = (width: number, height: number) => void;

/*
 * jsdom lays nothing out, so the canvas has no size and no step is ever in
 * view. Tests about a step that is already on screen give it one.
 */
const setCanvasSize: SetCanvasSizeFunction = (
  width: number,
  height: number,
): void => {
  const frame: HTMLElement = screen.getByTestId("workflow-canvas")
    .parentElement as HTMLElement;

  Object.defineProperty(frame, "clientWidth", {
    configurable: true,
    value: width,
  });
  Object.defineProperty(frame, "clientHeight", {
    configurable: true,
    value: height,
  });
};

type PressKeyFunction = (
  element: HTMLElement,
  init: { key: string } & Partial<KeyboardEventInit>,
) => boolean;

/** Presses a key on an element; true when nothing cancelled the keydown. */
const pressKey: PressKeyFunction = (
  element: HTMLElement,
  init: { key: string } & Partial<KeyboardEventInit>,
): boolean => {
  return fireEvent.keyDown(element, init);
};

beforeEach(() => {
  mockFlowProps = null;
  mockControlsProps = null;
  mockSettingsProps = null;
  mockPickerProps = [];
  mockCanvasActions = null;
  mockSetCenter.mockReset();
  mockSetCenter.mockResolvedValue(true);
  mockSetViewport.mockReset();
  mockGetViewport.mockReset();
  mockGetViewport.mockReturnValue({ x: 0, y: 0, zoom: 1 });
  mockGetZoom.mockReset();
  mockGetZoom.mockReturnValue(1);
  mockScreenToFlowPosition.mockReset();
  mockScreenToFlowPosition.mockImplementation(
    (pos: { x: number; y: number }) => {
      return pos;
    },
  );
});

afterEach(() => {
  cleanup();
  delete (window as unknown as { matchMedia?: unknown }).matchMedia;
});

describe("Workflow builder: adding a step leaves its settings closed", () => {
  test("choosing a component closes the picker and adds the step, selected, without opening its settings", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();
    expect(harness.onPickerUpdate).toHaveBeenLastCalledWith(false);
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(mockSettingsProps).toBeNull();
    expect(getRenderedNodes()).toHaveLength(2);
    expect(findRenderedNode("write-log-1").selected).toBe(true);
    expect(findRenderedNode("manual-trigger-1").selected).toBe(false);
  });

  test("clicking the new step opens its settings", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    fireEvent.click(getNodeElement("write-log-1"));

    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "write-log-1",
    );
    expect(getSettingsProps().workflowId).toEqual(harness.props.workflowId);
    expect("onClick" in findRenderedNode("write-log-1").data).toBe(false);
  });

  test("choosing a trigger from the placeholder does not open its settings either", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [placeholder],
    });
    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));
    fireEvent.click(
      screen.getByRole("button", { name: `Choose ${TRIGGER_METADATA.title}` }),
    );

    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(getStoredNodes(harness)).toHaveLength(1);
    expect(findRenderedNode("manual-trigger-1").selected).toBe(true);

    fireEvent.click(getNodeElement("manual-trigger-1"));
    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "manual-trigger-1",
    );
  });

  test("several steps can be added in a row without a dialog in between", () => {
    const harness: BuilderHarness = renderBuilder();

    for (let index: number = 1; index <= 3; index++) {
      addAction(harness);
      expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
      expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();
    }

    expect(getRenderedNodes()).toHaveLength(4);
    expect(
      getRenderedNodes()
        .filter((node: Node<WorkflowNodeRenderData>) => {
          return node.selected;
        })
        .map((node: Node<WorkflowNodeRenderData>) => {
          return node.data.id;
        }),
    ).toEqual(["write-log-3"]);
  });

  test("adding a step while the canvas is otherwise idle never opens a settings dialog later", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    // Anything that re-renders the builder must not bring the dialog back.
    harness.view.rerender(
      <Workflow {...harness.props} showComponentsPickerModal={false} />,
    );
    act(() => {
      mockFlowProps?.onNodesChange?.([
        {
          id: findRenderedNode("write-log-1").id,
          type: "dimensions",
          dimensions: { width: 256, height: 170 },
        },
      ]);
    });

    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
  });

  test("a step that still needs its required settings is drawn with that, and it is never saved", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    expect(findRenderedNode("write-log-1").data.issueSummary).toEqual({
      missingSettingMessages: ['"Message" is required but empty.'],
      errorMessages: [],
      warningMessages: [
        "Nothing connects to this step from the trigger, so it will never run.",
      ],
    });

    for (const node of getStoredNodes(harness)) {
      expect(node.data.issueSummary).toBeUndefined();
      expect(node.data.error).toBe("");
    }
  });

  test("filling in the required setting takes the setup prompt away", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);
    fireEvent.click(getNodeElement("write-log-1"));
    fireEvent.change(screen.getByRole("textbox", { name: "Step message" }), {
      target: { value: "Deployment finished" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save settings" }));

    expect(
      findRenderedNode("write-log-1").data.issueSummary?.missingSettingMessages,
    ).toEqual([]);
  });

  test("closing the picker without choosing anything opens nothing", () => {
    const harness: BuilderHarness = renderBuilder();
    openPicker(harness);
    fireEvent.click(screen.getByRole("button", { name: "Close picker" }));

    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(getRenderedNodes()).toHaveLength(1);
  });

  test("the component picker is handed the same catalog every time it opens, so it is organised and indexed once", () => {
    const harness: BuilderHarness = renderBuilder();

    // Three openings, with steps added (and the canvas redrawn) in between.
    addAction(harness);
    addAction(harness);
    openPicker(harness);

    const opened: Array<PickerProps> = mockPickerProps.filter(
      (props: PickerProps): boolean => {
        return props.componentsType === ComponentType.Component;
      },
    );

    expect(opened.length).toBeGreaterThanOrEqual(3);
    expect(opened[0]!.components).toEqual([ACTION_METADATA]);

    for (const props of opened) {
      expect(props.components).toBe(opened[0]!.components);
      expect(props.categories).toBe(opened[0]!.categories);
    }
  });

  test("the trigger picker is handed the triggers, the same array each time it opens", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    renderBuilder({ initialNodes: [placeholder] });

    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));
    fireEvent.click(screen.getByRole("button", { name: "Close picker" }));
    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));

    const opened: Array<PickerProps> = mockPickerProps.filter(
      (props: PickerProps): boolean => {
        return props.componentsType === ComponentType.Trigger;
      },
    );

    expect(opened.length).toBeGreaterThanOrEqual(2);
    expect(opened[0]!.components).toEqual([TRIGGER_METADATA]);

    for (const props of opened) {
      expect(props.components).toBe(opened[0]!.components);
    }
  });
});

describe("Workflow builder: the keyboard reaches a new step", () => {
  test("the new step takes the keyboard focus once it is on the canvas", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    expect(document.activeElement).toBe(getNodeElement("write-log-1"));
  });

  test("Enter on the focused step opens its settings", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    const notCancelled: boolean = pressKey(getNodeElement("write-log-1"), {
      key: "Enter",
    });

    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "write-log-1",
    );
    // Cancelled, so the Enter does not go on to type into the opened settings.
    expect(notCancelled).toBe(false);
  });

  test("Enter opens any step's settings, not only a new one", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    renderBuilder({ initialNodes: [trigger, action] });

    pressKey(screen.getByTestId(`workflow-node-${action.id}`), {
      key: "Enter",
    });

    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "write-log-1",
    );
  });

  test("Enter on the trigger placeholder opens the trigger picker", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    renderBuilder({ initialNodes: [placeholder] });

    pressKey(screen.getByTestId(`workflow-node-${placeholder.id}`), {
      key: "Enter",
    });

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
  });

  test("Space on the focused step opens its settings, on its way up", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    renderBuilder({ initialNodes: [action] });
    const element: HTMLElement = screen.getByTestId(
      `workflow-node-${action.id}`,
    );

    // Held down, Space is the canvas's pan key: nothing opens yet.
    pressKey(element, { key: " " });
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();

    const notCancelled: boolean = fireEvent.keyUp(element, { key: " " });

    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "write-log-1",
    );
    expect(notCancelled).toBe(false);
  });

  test("Space on the trigger placeholder opens the trigger picker", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    renderBuilder({ initialNodes: [placeholder] });

    fireEvent.keyUp(screen.getByTestId(`workflow-node-${placeholder.id}`), {
      key: " ",
    });

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
  });

  test.each([
    ["Space on the canvas", "workflow-canvas", { key: " " }],
    ["Shift+Space on a step", "step", { key: " ", shiftKey: true }],
    ["a letter's key-up on a step", "step", { key: "a" }],
    ["Enter's key-up on a step", "step", { key: "Enter" }],
  ])(
    "%s opens nothing",
    (
      _label: string,
      where: string,
      init: { key: string } & Partial<KeyboardEventInit>,
    ) => {
      const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
      renderBuilder({ initialNodes: [action] });

      fireEvent.keyUp(
        screen.getByTestId(
          where === "step" ? `workflow-node-${action.id}` : where,
        ),
        init,
      );

      expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    },
  );

  test.each([
    ["Space, held down", { key: " " }],
    ["a letter", { key: "a" }],
    ["Escape", { key: "Escape" }],
    ["Ctrl+Enter", { key: "Enter", ctrlKey: true }],
    ["Cmd+Enter", { key: "Enter", metaKey: true }],
    ["Alt+Enter", { key: "Enter", altKey: true }],
    ["Shift+Enter", { key: "Enter", shiftKey: true }],
  ])(
    "%s on a step opens nothing and is left alone",
    (_label: string, init: { key: string } & Partial<KeyboardEventInit>) => {
      const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
      renderBuilder({ initialNodes: [action] });

      const notCancelled: boolean = pressKey(
        screen.getByTestId(`workflow-node-${action.id}`),
        init,
      );

      expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
      expect(notCancelled).toBe(true);
    },
  );

  test("Enter on the canvas itself, rather than on a step, opens nothing", () => {
    renderBuilder();

    const notCancelled: boolean = pressKey(
      screen.getByTestId("workflow-canvas"),
      { key: "Enter" },
    );

    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(notCancelled).toBe(true);
  });

  test("an Enter something else already handled opens nothing", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    renderBuilder({ initialNodes: [action] });

    const element: HTMLElement = screen.getByTestId(
      `workflow-node-${action.id}`,
    );
    element.addEventListener("keydown", (event: KeyboardEvent) => {
      event.preventDefault();
    });
    pressKey(element, { key: "Enter" });

    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
  });

  test("Enter on a step that is no longer on the canvas opens nothing", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    renderBuilder({ initialNodes: [action] });

    const stray: HTMLDivElement = document.createElement("div");
    stray.className = "react-flow__node";
    stray.setAttribute("data-id", "deleted-node");
    screen.getByTestId("workflow-canvas").appendChild(stray);

    pressKey(stray, { key: "Enter" });

    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
  });

  test("focus that has gone somewhere else is not taken back", () => {
    const harness: BuilderHarness = renderBuilder();
    const elsewhere: HTMLInputElement = document.createElement("input");
    elsewhere.setAttribute("aria-label", "Somewhere else");
    document.body.appendChild(elsewhere);

    openPicker(harness);
    elsewhere.focus();
    chooseAction();

    expect(document.activeElement).toBe(elsewhere);
    elsewhere.remove();
  });

  test("the focused step's Enter is the only way in besides a click: adding never focuses the settings", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    expect(
      screen.getByTestId("workflow-canvas").contains(document.activeElement),
    ).toBe(true);
    expect(screen.queryByRole("textbox", { name: "Step message" })).toBeNull();
  });
});

describe("Workflow builder: bringing a new step into view", () => {
  test("a step that lands off screen is scrolled to, at the zoom the builder chose", () => {
    mockGetViewport.mockReturnValue({ x: 0, y: 0, zoom: 0.75 });
    const harness: BuilderHarness = renderBuilder();
    setCanvasSize(1200, 500);
    addAction(harness);

    // It lands at y 520, so at zoom 0.75 its bottom is drawn at 555.
    const added: Node<WorkflowNodeRenderData> = findRenderedNode("write-log-1");
    expect(added.position.y).toBe(520);
    expect(mockSetViewport).toHaveBeenCalledTimes(1);
    const [viewport, options] = mockSetViewport.mock.calls[0] as [
      { x: number; y: number; zoom: number },
      { duration: number },
    ];
    expect(viewport.zoom).toBe(0.75);
    // Only as far as it takes: the step's bottom ends up at the margin.
    expect(
      (added.position.y + NEW_NODE_HEIGHT_ESTIMATE) * 0.75 + viewport.y,
    ).toBe(500 - 24);
    expect(viewport.x).toBe(0);
    expect(options).toEqual({ duration: 200 });
    // The old behaviour centred on the step and reset the zoom to 1.
    expect(mockSetCenter).not.toHaveBeenCalled();
  });

  test("a step that lands in view does not move the canvas", () => {
    const harness: BuilderHarness = renderBuilder();
    setCanvasSize(1200, 900);
    addAction(harness);

    // The trigger sits at y 240, so the step lands at 240 + 200 + 80 = 520.
    expect(findRenderedNode("write-log-1").position.y).toBe(520);
    expect(mockSetViewport).not.toHaveBeenCalled();
    expect(mockSetCenter).not.toHaveBeenCalled();
  });

  test("a step under the minimap is scrolled clear of it", () => {
    const harness: BuilderHarness = renderBuilder();
    setCanvasSize(1200, 900);

    const minimap: HTMLDivElement = document.createElement("div");
    minimap.className = "react-flow__minimap";
    minimap.getBoundingClientRect = (): DOMRect => {
      return {
        left: 100,
        top: 600,
        right: 400,
        bottom: 880,
        width: 300,
        height: 280,
        x: 100,
        y: 600,
        toJSON: () => {
          return {};
        },
      } as DOMRect;
    };
    screen.getByTestId("workflow-canvas").appendChild(minimap);

    addAction(harness);

    expect(mockSetViewport).toHaveBeenCalledTimes(1);
    const [viewport] = mockSetViewport.mock.calls[0] as [
      { x: number; y: number; zoom: number },
    ];
    // The step's bottom has to clear the minimap's top, 600, by the margin.
    expect(520 + NEW_NODE_HEIGHT_ESTIMATE + viewport.y).toBe(600 - 24);
  });

  test("with reduced motion the canvas jumps rather than glides", () => {
    window.matchMedia = ((query: string) => {
      return {
        matches: query === "(prefers-reduced-motion: reduce)",
      };
    }) as unknown as typeof window.matchMedia;
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    const [, options] = mockSetViewport.mock.calls[0] as [
      unknown,
      { duration: number },
    ];
    expect(options).toEqual({ duration: 0 });
  });

  test("nothing moves until the canvas has finished starting up", () => {
    renderBuilder();
    expect(mockSetViewport).not.toHaveBeenCalled();
    expect(mockSetCenter).not.toHaveBeenCalled();
  });
});

describe("Workflow builder: configuring steps", () => {
  test("saving arguments updates the graph and reopening shows the saved values", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);
    fireEvent.click(getNodeElement("write-log-1"));

    fireEvent.change(screen.getByRole("textbox", { name: "Step message" }), {
      target: { value: "Deployment finished" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save settings" }));

    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    const stored: Node<WorkflowNodeRenderData> | undefined = getStoredNodes(
      harness,
    ).find((node: Node<WorkflowNodeRenderData>) => {
      return node.data.id === "write-log-1";
    });
    expect(stored?.data.arguments).toEqual({ message: "Deployment finished" });

    fireEvent.click(getNodeElement("write-log-1"));
    expect(screen.getByRole("textbox", { name: "Step message" })).toHaveValue(
      "Deployment finished",
    );
  });

  test("the settings get the step as it is drawn, and save it without what the canvas added", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);
    fireEvent.click(getNodeElement("write-log-1"));

    const drawn: WorkflowNodeRenderData = getSettingsProps()
      .component as WorkflowNodeRenderData;
    expect(drawn.issueSummary?.missingSettingMessages).toEqual([
      '"Message" is required but empty.',
    ]);

    act(() => {
      getSettingsProps().onSave({
        ...drawn,
        arguments: { message: "Hello" },
      });
    });

    const stored: Node<WorkflowNodeRenderData> | undefined = getStoredNodes(
      harness,
    ).find((node: Node<WorkflowNodeRenderData>) => {
      return node.data.id === "write-log-1";
    });
    expect(stored?.data).not.toHaveProperty("issueSummary");
    expect(stored?.data.error).toBe("");
    expect(stored?.data.arguments).toEqual({ message: "Hello" });
  });

  test("adding the same component twice keeps every identity unique and only the newest selected", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);
    addAction(harness);

    const nodes: Array<Node<WorkflowNodeRenderData>> = getRenderedNodes();
    expect(nodes).toHaveLength(3);
    expect(
      new Set(
        nodes.map((node: Node) => {
          return node.id;
        }),
      ).size,
    ).toBe(3);
    expect(
      new Set(
        nodes.map((node: Node<WorkflowNodeRenderData>) => {
          return node.data.internalId;
        }),
      ).size,
    ).toBe(3);
    expect(findRenderedNode("write-log-1").selected).toBe(false);
    expect(findRenderedNode("manual-trigger-1").selected).toBe(false);
    expect(findRenderedNode("write-log-2").selected).toBe(true);
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(document.activeElement).toBe(getNodeElement("write-log-2"));
  });

  test("allocates the next free component id without overwriting an existing step", () => {
    const existing: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    existing.data.arguments = { message: "Keep this message" };
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA), existing],
    });
    addAction(harness);

    expect(findRenderedNode("write-log-1").data.arguments).toEqual({
      message: "Keep this message",
    });
    expect(findRenderedNode("write-log-2").data.internalId).not.toBe(
      existing.data.internalId,
    );
  });

  test("places successive additions below existing steps instead of stacking them", () => {
    const existing: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    existing.position = { x: 400, y: 900 };
    existing.height = 180;
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA), existing],
    });
    addAction(harness);
    const first: Node<WorkflowNodeRenderData> = findRenderedNode("write-log-2");
    expect(first.position.y).toBeGreaterThan(1080);

    addAction(harness);
    expect(findRenderedNode("write-log-3").position.y).toBeGreaterThan(
      first.position.y,
    );
  });

  test("adding a step preserves existing connections and does not invent a new one", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const existing: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const edge: Edge = {
      id: "existing-connection",
      source: trigger.id,
      target: existing.id,
    };
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [trigger, existing],
      initialEdges: [edge],
    });
    addAction(harness);

    expect(mockFlowProps?.edges).toHaveLength(1);
    expect(mockFlowProps?.edges?.[0]).toEqual(expect.objectContaining(edge));
    expect(harness.onUpdated).toHaveBeenLastCalledWith(expect.any(Array), [
      expect.objectContaining(edge),
    ]);
  });

  test("closing configuration leaves the newly added step available for later editing", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);
    fireEvent.click(getNodeElement("write-log-1"));
    fireEvent.change(screen.getByRole("textbox", { name: "Step message" }), {
      target: { value: "Unsaved draft" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Close settings" }));

    const added: Node<WorkflowNodeRenderData> = findRenderedNode("write-log-1");
    expect(added.data.arguments?.["message"]).toBeUndefined();
    fireEvent.click(getNodeElement("write-log-1"));
    expect(screen.getByRole("textbox", { name: "Step message" })).toHaveValue(
      "",
    );
  });
});

describe("Workflow builder: trigger setup and deletion", () => {
  test("the placeholder opens the trigger picker, and the chosen trigger replaces it", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [placeholder],
    });
    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(
      screen.queryByText(`Choose ${ACTION_METADATA.title}`),
    ).not.toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", { name: `Choose ${TRIGGER_METADATA.title}` }),
    );

    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(getStoredNodes(harness)).toHaveLength(1);
    expect(getRenderedNodes()[0]?.data.nodeType).toBe(NodeType.Node);
    expect(getRenderedNodes()[0]?.data.id).toBe("manual-trigger-1");
  });

  test("replacing a placeholder preserves existing components and selects only the new trigger", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const existing: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    existing.selected = true;
    existing.data.arguments = { message: "Existing work" };
    renderBuilder({ initialNodes: [placeholder, existing] });

    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));
    fireEvent.click(
      screen.getByRole("button", { name: `Choose ${TRIGGER_METADATA.title}` }),
    );

    expect(getRenderedNodes()).toHaveLength(2);
    expect(findRenderedNode("write-log-1").data.arguments).toEqual({
      message: "Existing work",
    });
    expect(findRenderedNode("write-log-1").selected).toBe(false);
    expect(findRenderedNode("manual-trigger-1").selected).toBe(true);
    expect(
      getRenderedNodes().some((node: Node<WorkflowNodeRenderData>) => {
        return node.data.nodeType === NodeType.PlaceholderNode;
      }),
    ).toBe(false);
    expect(mockFlowProps?.edges).toEqual([]);
    expect(document.activeElement).toBe(getNodeElement("manual-trigger-1"));
  });

  test("deleting a trigger restores a clickable placeholder and removes only its connections", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const first: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const second: Node<NodeDataProp> = makeNode(ACTION_METADATA, 2);
    const retained: Edge = {
      id: "between-components",
      source: first.id,
      target: second.id,
    };
    renderBuilder({
      initialNodes: [trigger, first, second],
      initialEdges: [
        { id: "from-trigger", source: trigger.id, target: first.id },
        retained,
      ],
    });

    fireEvent.click(screen.getByTestId(`workflow-node-${trigger.id}`));
    fireEvent.click(screen.getByRole("button", { name: "Delete step" }));

    const placeholder: Node<WorkflowNodeRenderData> | undefined =
      getRenderedNodes().find((node: Node<WorkflowNodeRenderData>) => {
        return node.data.nodeType === NodeType.PlaceholderNode;
      });
    expect("onClick" in (placeholder?.data || {})).toBe(false);
    expect(getRenderedNodes()).toHaveLength(3);
    expect(mockFlowProps?.edges).toEqual([expect.objectContaining(retained)]);
    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder?.id}`));
    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
  });

  test("deleting an ordinary component keeps its trigger and other nodes interactive", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    renderBuilder({ initialNodes: [trigger, action] });

    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
    fireEvent.click(screen.getByRole("button", { name: "Delete step" }));

    expect(getRenderedNodes()).toHaveLength(1);
    expect(getRenderedNodes()[0]?.data.nodeType).toBe(NodeType.Node);
    fireEvent.click(screen.getByTestId(`workflow-node-${trigger.id}`));
    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "manual-trigger-1",
    );
  });

  test("deleting a component before a trigger is configured keeps exactly one usable placeholder", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const other: Node<NodeDataProp> = makeNode(ACTION_METADATA, 2);
    renderBuilder({ initialNodes: [placeholder, action, other] });
    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
    fireEvent.click(screen.getByRole("button", { name: "Delete step" }));

    const placeholders: Array<Node<WorkflowNodeRenderData>> =
      getRenderedNodes().filter((node: Node<WorkflowNodeRenderData>) => {
        return node.data.nodeType === NodeType.PlaceholderNode;
      });
    expect(placeholders).toHaveLength(1);
    expect(getRenderedNodes()).toHaveLength(2);
    expect(placeholders[0]?.id).toBe(placeholder.id);
    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));
    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
  });
});

/*
 * "When there are no triggers on the form, the Add Component button should
 * say 'Add Trigger' so it's easier for people to use and understand." - the
 * maintainer. The page draws the toolbar button's name (WorkflowAddButton);
 * the canvas opens the panel of that name, read from its own nodes when the
 * button is pressed. The Builder page's tests hold the name to the same
 * canvases.
 */
describe("Workflow builder: the toolbar's add button opens the panel it names", () => {
  type LastPickerFunction = () => PickerProps;

  const lastPicker: LastPickerFunction = (): PickerProps => {
    const last: PickerProps | undefined =
      mockPickerProps[mockPickerProps.length - 1];

    if (!last) {
      throw new Error("Expected a picker to have opened.");
    }

    return last;
  };

  type ChooseTriggerFunction = () => void;

  const chooseTrigger: ChooseTriggerFunction = (): void => {
    fireEvent.click(
      screen.getByRole("button", { name: `Choose ${TRIGGER_METADATA.title}` }),
    );
  };

  test("a workflow from scratch, only the dashed card: Add Trigger, offering the triggers", () => {
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [getPlaceholderTriggerNode()],
    });
    openPicker(harness);

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();
    expect(lastPicker().componentsType).toBe(ComponentType.Trigger);
    expect(lastPicker().components).toEqual([TRIGGER_METADATA]);
    expect(
      screen.queryByRole("button", { name: `Choose ${ACTION_METADATA.title}` }),
    ).not.toBeInTheDocument();
    // The page made the request itself; it hears only when the panel closes.
    expect(harness.onPickerUpdate).not.toHaveBeenCalled();
  });

  test("a canvas with nothing on it at all: Add Trigger", () => {
    const harness: BuilderHarness = renderBuilder({ initialNodes: [] });
    openPicker(harness);

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();
  });

  test("once the workflow has a trigger: Add Component, offering the steps", () => {
    const harness: BuilderHarness = renderBuilder();
    openPicker(harness);

    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(lastPicker().componentsType).toBe(ComponentType.Component);
    expect(lastPicker().components).toEqual([ACTION_METADATA]);
    expect(harness.onPickerUpdate).not.toHaveBeenCalled();
  });

  test("choosing a trigger in it puts the trigger in the dashed card's place, selected and focused, its settings closed", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [placeholder],
    });
    openPicker(harness);
    chooseTrigger();

    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(harness.onPickerUpdate).toHaveBeenLastCalledWith(false);

    const stored: Array<Node<WorkflowNodeRenderData>> = getStoredNodes(harness);

    expect(
      stored.map((node: Node<WorkflowNodeRenderData>) => {
        return [node.data.nodeType, node.data.componentType, node.data.id];
      }),
    ).toEqual([[NodeType.Node, ComponentType.Trigger, "manual-trigger-1"]]);
    // Where the dashed card was.
    expect(findRenderedNode("manual-trigger-1").position).toEqual(
      placeholder.position,
    );
    expect(findRenderedNode("manual-trigger-1").selected).toBe(true);
    expect(document.activeElement).toBe(getNodeElement("manual-trigger-1"));
  });

  test("steps whose trigger was deleted keep their settings when the new trigger comes in", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    action.data.arguments = { message: "Deployment finished" };
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [getPlaceholderTriggerNode(), action],
    });
    openPicker(harness);

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();

    chooseTrigger();

    expect(
      getStoredNodes(harness)
        .map((node: Node<WorkflowNodeRenderData>) => {
          return node.data.id;
        })
        .sort(),
    ).toEqual(["manual-trigger-1", "write-log-1"]);
    expect(findRenderedNode("write-log-1").data.arguments).toEqual({
      message: "Deployment finished",
    });
    expect(
      getStoredNodes(harness).some((node: Node<WorkflowNodeRenderData>) => {
        return node.data.nodeType === NodeType.PlaceholderNode;
      }),
    ).toBe(false);
  });

  test("the press after the first trigger is in opens Add Component", () => {
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [getPlaceholderTriggerNode()],
    });
    openPicker(harness);
    chooseTrigger();

    openPicker(harness);

    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();

    chooseAction();

    expect(
      getStoredNodes(harness).map((node: Node<WorkflowNodeRenderData>) => {
        return node.data.id;
      }),
    ).toEqual(["manual-trigger-1", "write-log-1"]);
  });

  test("a trigger added from the dashed card turns the next press into Add Component too", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [placeholder],
    });
    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));
    chooseTrigger();

    openPicker(harness);

    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
  });

  test("deleting the last trigger brings Add Trigger back", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [trigger, makeNode(ACTION_METADATA)],
    });

    openPicker(harness);
    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Close picker" }));

    fireEvent.click(screen.getByTestId(`workflow-node-${trigger.id}`));
    fireEvent.click(screen.getByRole("button", { name: "Delete step" }));

    openPicker(harness);

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();

    chooseTrigger();

    expect(
      getStoredNodes(harness)
        .map((node: Node<WorkflowNodeRenderData>) => {
          return [node.data.nodeType, node.data.id];
        })
        .sort(),
    ).toEqual([
      [NodeType.Node, "manual-trigger-1"],
      [NodeType.Node, "write-log-1"],
    ]);
  });

  test("closed without a choice: nothing is added, and the page hears it closed so the button opens it again", () => {
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [getPlaceholderTriggerNode()],
    });
    const before: Array<Node<WorkflowNodeRenderData>> = getStoredNodes(harness);

    openPicker(harness);
    fireEvent.click(screen.getByRole("button", { name: "Close picker" }));

    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(harness.onPickerUpdate).toHaveBeenLastCalledWith(false);
    expect(getStoredNodes(harness)).toEqual(before);

    openPicker(harness);

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
  });

  test("the page hears an add panel close, whichever opened it, and never hears one open", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [placeholder],
    });

    // Nothing has closed yet.
    expect(harness.onPickerUpdate).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
    expect(harness.onPickerUpdate).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Close picker" }));

    expect(harness.onPickerUpdate.mock.calls).toEqual([[false]]);

    openPicker(harness);
    chooseTrigger();

    expect(harness.onPickerUpdate.mock.calls).toEqual([[false], [false]]);
  });

  test("the page taking its request back closes whichever panel the button opened", () => {
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [getPlaceholderTriggerNode()],
    });
    openPicker(harness);

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();

    harness.view.rerender(
      <Workflow {...harness.props} showComponentsPickerModal={false} />,
    );

    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(harness.onPickerUpdate).toHaveBeenLastCalledWith(false);
  });

  test("a panel the dashed card opens in the canvas's first moment stays open: starting without a request closes nothing", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    let pressed: boolean = false;

    /*
     * The dashed card pressed in the commit that first draws the canvas,
     * before the canvas's first effects have run: a quick tap as the
     * Builder finishes loading, and what the Builder's tests did when its
     * graph loaded outside act. Those first effects used to close both
     * panels, as if a request had been taken back.
     */
    const PressOnFirstDraw: React.FunctionComponent<{
      children: ReactElement;
    }> = (pressProps: { children: ReactElement }): ReactElement => {
      React.useLayoutEffect(() => {
        const card: HTMLElement | null = document.querySelector(
          `[data-testid="workflow-node-${placeholder.id}"]`,
        );

        if (card) {
          card.click();
          pressed = true;
        }
      }, []);

      return pressProps.children;
    };

    render(
      <PressOnFirstDraw>
        <Workflow
          initialNodes={[placeholder]}
          initialEdges={[]}
          workflowId={new ObjectID("11111111-1111-4111-8111-111111111111")}
          showComponentsPickerModal={false}
          showRunModal={false}
          onWorkflowUpdated={getJestMockFunction()}
          onComponentPickerModalUpdate={getJestMockFunction()}
          onRunModalUpdate={getJestMockFunction()}
          onRun={getJestMockFunction()}
        />
      </PressOnFirstDraw>,
    );

    expect(pressed).toBe(true);
    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
  });

  test("the request a page makes before the canvas is drawn opens the panel the canvas starts with", () => {
    renderBuilder({
      initialNodes: [getPlaceholderTriggerNode()],
      showComponentsPickerModal: true,
    });

    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();

    cleanup();
    mockPickerProps = [];

    renderBuilder({ showComponentsPickerModal: true });

    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
  });

  /*
   * A page that keeps its request from what the canvas tells it, as the
   * Builder does. When the request and a panel changed in the same render,
   * a canvas that told the page every opening as well as every closing set
   * the two chasing each other: the request opened a panel while the closed
   * panel cleared the request, and round again, for ever (the page never
   * settled, and its tests hung). The canvas now tells only the closing.
   */
  type RenderFeedbackPageFunction = (initialNodes: Array<Node>) => {
    reports: () => number;
    request: (value: boolean) => void;
  };

  const renderFeedbackPage: RenderFeedbackPageFunction = (
    initialNodes: Array<Node>,
  ): { reports: () => number; request: (value: boolean) => void } => {
    let reports: number = 0;
    let setRequest: (value: boolean) => void = (): void => {};

    const Page: React.FunctionComponent = (): ReactElement => {
      const [isRequested, setIsRequested] = React.useState<boolean>(false);
      setRequest = setIsRequested;

      return (
        <Workflow
          initialNodes={initialNodes}
          initialEdges={[]}
          workflowId={new ObjectID("11111111-1111-4111-8111-111111111111")}
          showComponentsPickerModal={isRequested}
          showRunModal={false}
          onWorkflowUpdated={() => {}}
          onComponentPickerModalUpdate={(isShown: boolean) => {
            reports++;

            // A canvas going round: stop feeding it, so the test can fail.
            if (reports <= 20) {
              setIsRequested(isShown);
            }
          }}
          onRunModalUpdate={() => {}}
          onRun={() => {}}
        />
      );
    };

    render(<Page />);

    return {
      reports: (): number => {
        return reports;
      },
      request: (value: boolean): void => {
        setRequest(value);
      },
    };
  };

  test("a page that keeps its request from the canvas's word opens one panel at a time", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const page: { reports: () => number; request: (value: boolean) => void } =
      renderFeedbackPage([placeholder]);

    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));

    expect(screen.getAllByTestId("picker-Trigger")).toHaveLength(1);
    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();

    chooseTrigger();

    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();

    // The button, pressed now: the first trigger is in, so Add Component.
    act(() => {
      page.request(true);
    });

    expect(screen.getAllByTestId("picker-Component")).toHaveLength(1);
    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(page.reports()).toBe(1);
  });

  test("its request and a closing panel in the same render settle at once, rather than chase each other", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const page: { reports: () => number; request: (value: boolean) => void } =
      renderFeedbackPage([placeholder]);

    fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));

    act(() => {
      // The trigger is chosen, closing the panel, as the button is pressed.
      chooseTrigger();
      page.request(true);
    });

    // Two closings told at most: the trigger panel's, and one more.
    expect(page.reports()).toBeLessThanOrEqual(2);
    expect(screen.queryAllByTestId("picker-Trigger")).toHaveLength(0);
    expect(
      screen.queryAllByTestId("picker-Component").length,
    ).toBeLessThanOrEqual(1);
  });

  test("so do a closing panel and a request taken back", () => {
    const page: { reports: () => number; request: (value: boolean) => void } =
      renderFeedbackPage([makeNode(TRIGGER_METADATA)]);

    act(() => {
      page.request(true);
    });

    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();

    act(() => {
      fireEvent.click(screen.getByRole("button", { name: "Close picker" }));
      page.request(false);
    });

    expect(page.reports()).toBeLessThanOrEqual(2);
    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();
    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
  });
});

describe("Workflow builder: rendering and persistence boundaries", () => {
  test("existing nodes open settings without mutating the initial graph to attach callbacks", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const originalData: NodeDataProp = action.data;
    const original: string = JSON.stringify(action);
    renderBuilder({ initialNodes: [action] });

    expect(action.data).toBe(originalData);
    expect("onClick" in action.data).toBe(false);
    expect(JSON.stringify(action)).toBe(original);
    expect("onClick" in findRenderedNode("write-log-1").data).toBe(false);
    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "write-log-1",
    );
  });

  test("lint messages remain render-only and click callbacks are never sent for persistence", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [trigger, action],
      initialEdges: [
        { id: "connected", source: trigger.id, target: action.id },
      ],
    });

    expect(findRenderedNode("write-log-1").data.error).toContain("Message");
    expect(
      findRenderedNode("write-log-1").data.issueSummary?.missingSettingMessages,
    ).toEqual(['"Message" is required but empty.']);
    for (const node of getStoredNodes(harness)) {
      expect(node.data.error).toBe("");
      expect("onClick" in node.data).toBe(false);
      expect(node.data.issueSummary).toBeUndefined();
    }
    expect(harness.onLint).toHaveBeenLastCalledWith(
      expect.objectContaining({ errorCount: 1 }),
    );

    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
    fireEvent.change(screen.getByRole("textbox", { name: "Step message" }), {
      target: { value: "Configured" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save settings" }));

    expect(findRenderedNode("write-log-1").data.error).toBe("");
    expect(findRenderedNode("write-log-1").data.issueSummary).toBeUndefined();
    expect(harness.onLint).toHaveBeenLastCalledWith(
      expect.objectContaining({ errorCount: 0 }),
    );
    for (const node of getStoredNodes(harness)) {
      expect(node.data.error).toBe("");
      expect("onClick" in node.data).toBe(false);
      expect(node.data).not.toHaveProperty("issueSummary");
    }
  });

  test("a step the checks have nothing to say about is handed to the canvas untouched", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    action.data.arguments = { message: "Configured" };
    renderBuilder({
      initialNodes: [trigger, action],
      initialEdges: [
        { id: "connected", source: trigger.id, target: action.id },
      ],
    });

    // Same object, so react-flow can skip redrawing it.
    expect(findRenderedNode("write-log-1").data).toBe(action.data);
    expect(findRenderedNode("manual-trigger-1").data).toBe(trigger.data);
  });

  test("editing an existing step does not modify the node objects supplied by its caller", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    action.data.arguments = { message: "Original" };
    renderBuilder({ initialNodes: [action] });
    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
    fireEvent.change(screen.getByRole("textbox", { name: "Step message" }), {
      target: { value: "Changed" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save settings" }));

    expect(action.data.arguments).toEqual({ message: "Original" });
    expect(findRenderedNode("write-log-1").data.arguments).toEqual({
      message: "Changed",
    });
  });

  test("renaming a step updates its existing node by internal identity and keeps it clickable", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const harness: BuilderHarness = renderBuilder({ initialNodes: [action] });
    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
    act(() => {
      const settings: SettingsProps = getSettingsProps();
      settings.onSave({ ...settings.component, id: "deployment-log" });
    });

    expect(getStoredNodes(harness)).toHaveLength(1);
    const renamed: Node<WorkflowNodeRenderData> =
      findRenderedNode("deployment-log");
    expect(renamed.id).toBe(action.id);
    expect(renamed.data.internalId).toBe(action.data.internalId);
    fireEvent.click(screen.getByTestId(`workflow-node-${renamed.id}`));
    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "deployment-log",
    );
  });

  test("the webhook secret key, whether it may be seen, and its reset reach a step's settings", () => {
    /*
     * The Webhook trigger's settings show, copy and reset the URL built from
     * the key. The canvas only carries what the builder page loaded and how
     * it saves a new key; it decides nothing about either.
     */
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const onResetWebhookSecretKey: MockFunction = getJestMockFunction();

    renderBuilder({
      initialNodes: [trigger],
      webhookSecretKey: "secret-1",
      canSeeWebhookSecretKey: true,
      onResetWebhookSecretKey: onResetWebhookSecretKey,
    });
    fireEvent.click(screen.getByTestId(`workflow-node-${trigger.id}`));

    expect(getSettingsProps().webhookSecretKey).toBe("secret-1");
    expect(getSettingsProps().canSeeWebhookSecretKey).toBe(true);
    expect(getSettingsProps().onResetWebhookSecretKey).toBe(
      onResetWebhookSecretKey,
    );
  });

  test("a key reset while a step's settings are open reaches them without reopening", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [trigger],
      webhookSecretKey: "secret-1",
      canSeeWebhookSecretKey: true,
    });

    fireEvent.click(screen.getByTestId(`workflow-node-${trigger.id}`));

    harness.view.rerender(
      <Workflow {...harness.props} webhookSecretKey="secret-2" />,
    );

    expect(screen.getByTestId("step-settings")).toBeInTheDocument();
    expect(getSettingsProps().webhookSecretKey).toBe("secret-2");
  });

  test("a builder that could not read the key says so to the settings", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);

    renderBuilder({
      initialNodes: [trigger],
      webhookSecretKey: "",
      canSeeWebhookSecretKey: false,
    });
    fireEvent.click(screen.getByTestId(`workflow-node-${trigger.id}`));

    expect(getSettingsProps().canSeeWebhookSecretKey).toBe(false);
    expect(getSettingsProps().webhookSecretKey).toBe("");
  });

  test("the settings value picker receives only real graph steps", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    renderBuilder({ initialNodes: [placeholder, action] });
    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));

    expect(getSettingsProps().graphComponents).toHaveLength(1);
    expect(getSettingsProps().graphComponents[0]?.id).toBe("write-log-1");
  });

  /*
   * The value picker only offers what exists when a step runs: the trigger
   * and the steps before it. The builder is the one that knows the edges.
   */
  test("a step's settings are told which steps run before it and after it", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const first: Node<NodeDataProp> = makeNode(ACTION_METADATA, 1);
    const second: Node<NodeDataProp> = makeNode(ACTION_METADATA, 2);
    const third: Node<NodeDataProp> = makeNode(ACTION_METADATA, 3);
    const edges: Array<Edge> = [
      { id: "e1", source: trigger.id, target: first.id },
      { id: "e2", source: first.id, target: second.id },
      { id: "e3", source: second.id, target: third.id },
    ];

    renderBuilder({
      initialNodes: [trigger, first, second, third],
      initialEdges: edges,
    });
    fireEvent.click(screen.getByTestId(`workflow-node-${second.id}`));

    const valueSources: NonNullable<SettingsProps["valueSources"]> =
      getSettingsProps().valueSources!;

    expect(
      valueSources.upstream.map((step: NodeDataProp) => {
        return step.id;
      }),
    ).toEqual(["manual-trigger-1", "write-log-1"]);
    expect(valueSources.downstreamIds).toEqual(["write-log-3"]);
    expect(valueSources.hasIncomingConnection).toBe(true);
  });

  test("a step nothing connects to yet can read the trigger, and is told it is not connected", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);

    renderBuilder({ initialNodes: [trigger, action], initialEdges: [] });
    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));

    const valueSources: NonNullable<SettingsProps["valueSources"]> =
      getSettingsProps().valueSources!;

    expect(
      valueSources.upstream.map((step: NodeDataProp) => {
        return step.id;
      }),
    ).toEqual(["manual-trigger-1"]);
    expect(valueSources.hasIncomingConnection).toBe(false);
  });

  test("an edge drawn on the canvas counts the next time a step's settings open", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const first: Node<NodeDataProp> = makeNode(ACTION_METADATA, 1);
    const second: Node<NodeDataProp> = makeNode(ACTION_METADATA, 2);

    renderBuilder({
      initialNodes: [trigger, first, second],
      initialEdges: [{ id: "e1", source: trigger.id, target: first.id }],
    });

    act(() => {
      mockFlowProps?.onConnect?.({
        source: first.id,
        target: second.id,
        sourceHandle: "out",
        targetHandle: "in",
      });
    });

    fireEvent.click(screen.getByTestId(`workflow-node-${second.id}`));

    expect(
      getSettingsProps().valueSources!.upstream.map((step: NodeDataProp) => {
        return step.id;
      }),
    ).toEqual(["manual-trigger-1", "write-log-1"]);
  });

  test("an issue-panel request opens the matching step and acknowledges missing steps", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const onStepOpened: MockFunction = getJestMockFunction();
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [action],
      openStepForNodeId: action.id,
      onStepOpened: onStepOpened,
    });

    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "write-log-1",
    );
    expect(onStepOpened).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Close settings" }));
    harness.view.rerender(
      <Workflow {...harness.props} openStepForNodeId="removed-node" />,
    );

    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(onStepOpened).toHaveBeenCalledTimes(2);
  });

  test("dragging a step through ReactFlow updates its saved position and preserves edit access", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const harness: BuilderHarness = renderBuilder({ initialNodes: [action] });
    act(() => {
      mockFlowProps?.onNodesChange?.([
        {
          id: action.id,
          type: "position",
          position: { x: 720, y: 480 },
          dragging: false,
        },
      ]);
    });

    expect(getStoredNodes(harness)[0]?.position).toEqual({ x: 720, y: 480 });
    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
    expect(screen.getByTestId("settings-step-id")).toHaveTextContent(
      "write-log-1",
    );
  });
});

/*
 * The Builder as a view, for someone who may open the workflow but not
 * change it (WorkflowViewOnly): a Workflow Member, who runs workflows, or a
 * viewer. Every change they made used to fail to save.
 */
describe("Workflow builder: a view, for someone who may not change the workflow", () => {
  const VIEW_ONLY_REASON: string =
    "Changing this workflow takes permission to edit it. You need one of these permissions: Project Owner, Project Admin, Edit Workflow, Workflow Admin.";

  test("nothing on the canvas moves, connects or is deleted", () => {
    renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA), makeNode(ACTION_METADATA)],
      editDisabledReason: VIEW_ONLY_REASON,
    });

    expect(mockFlowProps).toEqual(
      expect.objectContaining({
        nodesDraggable: false,
        nodesConnectable: false,
        edgesUpdatable: false,
        deleteKeyCode: null,
      }),
    );
  });

  test("an editor's canvas moves, connects and deletes as it always did", () => {
    renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA), makeNode(ACTION_METADATA)],
    });

    expect(mockFlowProps).toEqual(
      expect.objectContaining({
        nodesDraggable: true,
        nodesConnectable: true,
        edgesUpdatable: true,
        deleteKeyCode: ["Backspace", "Delete"],
      }),
    );
    // The controls keep their lock, which an editor may press.
    expect(mockControlsProps?.showInteractive).toBe(true);
  });

  /*
   * react-flow's controls carry a lock that turns dragging and connecting
   * on and off in its own store: pressed twice on a view, steps could be
   * dragged again (nothing was saved, but the view was not one). A view's
   * controls zoom and fit only.
   */
  test("the canvas's controls have no lock to turn editing back on", () => {
    renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA), makeNode(ACTION_METADATA)],
      editDisabledReason: VIEW_ONLY_REASON,
    });

    expect(mockControlsProps).not.toBeNull();
    expect(mockControlsProps?.showInteractive).toBe(false);
  });

  test("the dashed card opens no panel, by a click or by Enter", () => {
    const placeholder: Node = getPlaceholderTriggerNode();

    renderBuilder({
      initialNodes: [placeholder, makeNode(ACTION_METADATA)],
      editDisabledReason: VIEW_ONLY_REASON,
    });

    const card: HTMLElement = screen.getByTestId(
      `workflow-node-${placeholder.id}`,
    );

    fireEvent.click(card);
    card.focus();
    pressKey(card, { key: "Enter" });

    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();
    expect(mockPickerProps).toHaveLength(0);
  });

  test("a request from the toolbar opens nothing either", () => {
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA)],
      editDisabledReason: VIEW_ONLY_REASON,
    });

    openPicker(harness);

    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();
    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
  });

  test("a step still opens, to be read: its settings are told why they are a view", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);

    renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA), action],
      editDisabledReason: VIEW_ONLY_REASON,
    });

    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));

    expect(screen.getByTestId("step-settings")).toBeInTheDocument();
    expect(getSettingsProps().readOnlyReason).toBe(VIEW_ONLY_REASON);
  });

  test("an editor's step settings are told nothing of the kind", () => {
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);

    renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA), action],
    });

    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));

    expect(getSettingsProps().readOnlyReason).toBeUndefined();
  });

  test("the run panel of a workflow with no trigger offers no Add Trigger", () => {
    renderBuilder({
      initialNodes: [getPlaceholderTriggerNode()],
      showRunModal: true,
      editDisabledReason: VIEW_ONLY_REASON,
    });

    expect(screen.getByTestId("run-workflow-modal")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Add Trigger from the run panel" }),
    ).not.toBeInTheDocument();
  });

  test("becoming a view while a page is open locks the canvas at once", () => {
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [makeNode(TRIGGER_METADATA)],
    });

    expect(mockFlowProps?.nodesDraggable).toBe(true);

    harness.view.rerender(
      <Workflow {...harness.props} editDisabledReason={VIEW_ONLY_REASON} />,
    );

    expect(mockFlowProps?.nodesDraggable).toBe(false);
    expect(mockFlowProps?.deleteKeyCode).toBeNull();
  });
});

describe("Workflow builder: running and modal state", () => {
  test.each([
    "component picker",
    "trigger picker",
    "toolbar's trigger picker",
    "settings",
    "run",
  ])(
    "%s suspends canvas keyboard shortcuts until it closes",
    (modal: string) => {
      const placeholder: Node = getPlaceholderTriggerNode();
      const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
      /*
       * The toolbar's button opens Add Component only once the workflow has
       * a trigger; without one it opens Add Trigger.
       */
      const harness: BuilderHarness = renderBuilder({
        initialNodes:
          modal === "component picker"
            ? [makeNode(TRIGGER_METADATA), action]
            : [placeholder, action],
      });

      expect(mockFlowProps).toEqual(
        expect.objectContaining({
          panActivationKeyCode: "Space",
          deleteKeyCode: ["Backspace", "Delete"],
          selectionKeyCode: "Shift",
        }),
      );

      let closeButton: string = "Close picker";

      if (modal === "component picker") {
        openPicker(harness);
        expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
      } else if (modal === "trigger picker") {
        fireEvent.click(screen.getByTestId(`workflow-node-${placeholder.id}`));
      } else if (modal === "toolbar's trigger picker") {
        openPicker(harness);
        expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
      } else if (modal === "settings") {
        closeButton = "Close settings";
        fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
      } else {
        closeButton = "Close run";
        harness.view.rerender(
          <Workflow {...harness.props} showRunModal={true} />,
        );
      }

      expect(mockFlowProps).toEqual(
        expect.objectContaining({
          panActivationKeyCode: null,
          deleteKeyCode: null,
          selectionKeyCode: null,
        }),
      );
      fireEvent.click(screen.getByRole("button", { name: closeButton }));
      expect(mockFlowProps).toEqual(
        expect.objectContaining({
          panActivationKeyCode: "Space",
          deleteKeyCode: ["Backspace", "Delete"],
          selectionKeyCode: "Shift",
        }),
      );
      expect(getStoredNodes(harness)).toHaveLength(2);
    },
  );

  test("right after a step is added the canvas shortcuts are live, since no dialog is open", () => {
    const harness: BuilderHarness = renderBuilder();
    addAction(harness);

    expect(mockFlowProps).toEqual(
      expect.objectContaining({
        panActivationKeyCode: "Space",
        deleteKeyCode: ["Backspace", "Delete"],
        selectionKeyCode: "Shift",
      }),
    );
  });

  test("turning the external run flag off closes the run modal without closing the component picker", () => {
    const harness: BuilderHarness = renderBuilder({
      showRunModal: true,
      showComponentsPickerModal: true,
    });
    expect(screen.getByTestId("run-workflow-modal")).toBeInTheDocument();
    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
    harness.view.rerender(<Workflow {...harness.props} showRunModal={false} />);

    expect(screen.queryByTestId("run-workflow-modal")).not.toBeInTheDocument();
    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
    expect(harness.onRunUpdate).toHaveBeenLastCalledWith(false);
  });

  test("an initially closed run modal does not suppress an explicitly opened component picker", () => {
    renderBuilder({ showRunModal: false, showComponentsPickerModal: true });
    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
    expect(screen.queryByTestId("run-workflow-modal")).not.toBeInTheDocument();
  });

  test("the run modal receives the actual trigger and forwards the run request", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [makeNode(ACTION_METADATA), trigger],
      showRunModal: true,
    });

    expect(screen.getByTestId("run-trigger-id")).toHaveTextContent(
      "manual-trigger-1",
    );
    fireEvent.click(screen.getByRole("button", { name: "Confirm run" }));
    expect(harness.onRun).toHaveBeenCalledWith(
      expect.objectContaining({ internalId: trigger.data.internalId }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Close run" }));
    expect(screen.queryByTestId("run-workflow-modal")).not.toBeInTheDocument();
    expect(harness.onRunUpdate).toHaveBeenLastCalledWith(false);
  });

  test("only action settings offer running a single step", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const onRunStep: MockFunction = getJestMockFunction();
    renderBuilder({ initialNodes: [trigger, action], onRunStep: onRunStep });
    fireEvent.click(screen.getByTestId(`workflow-node-${trigger.id}`));
    expect(
      screen.queryByRole("button", { name: "Run this step" }),
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Close settings" }));
    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));
    fireEvent.click(screen.getByRole("button", { name: "Run this step" }));

    expect(onRunStep).toHaveBeenCalledWith(
      expect.objectContaining({ internalId: action.data.internalId }),
    );
  });

  test("closing the picker reports its state without changing the graph", () => {
    const harness: BuilderHarness = renderBuilder();
    const initialNodes: Array<Node<WorkflowNodeRenderData>> =
      getStoredNodes(harness);
    openPicker(harness);
    fireEvent.click(screen.getByRole("button", { name: "Close picker" }));

    expect(harness.onPickerUpdate).toHaveBeenLastCalledWith(false);
    expect(getStoredNodes(harness)).toEqual(initialNodes);
    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
  });
});

describe("Workflow builder: a workflow that is off", () => {
  /*
   * The page says when the workflow is off (and not archived): runs started
   * here are then test runs. A step's settings are told too, so the Webhook
   * and Incoming Email triggers can say their URL or address starts nothing
   * until the workflow is on (ComponentPrimaryPanel).
   */
  test.each([
    { runsAreTestRuns: true, isWorkflowOff: true },
    { runsAreTestRuns: false, isWorkflowOff: false },
    { runsAreTestRuns: undefined, isWorkflowOff: false },
  ])(
    "a step's settings are told the workflow is off exactly when runs from here are test runs ($runsAreTestRuns)",
    (data: {
      runsAreTestRuns: boolean | undefined;
      isWorkflowOff: boolean;
    }) => {
      const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);

      renderBuilder({
        initialNodes: [trigger],
        runsAreTestRuns: data.runsAreTestRuns,
      });

      fireEvent.click(screen.getByTestId(`workflow-node-${trigger.id}`));

      expect(getSettingsProps().isWorkflowOff).toBe(data.isWorkflowOff);
    },
  );
});

describe("Workflow builder: a test run asked for from a step's settings", () => {
  /*
   * While the workflow is off, a step after a Webhook or Incoming Email
   * trigger that nothing has reached offers "Test with Run Workflow" in its
   * value picker. The settings save the step (which closes them), then ask
   * the builder to open Run Workflow on the trigger.
   */
  test("the settings save, close, and Run Workflow opens on the trigger", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [action, trigger],
      runsAreTestRuns: true,
    });

    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));

    const settings: SettingsProps = getSettingsProps();
    expect(settings.onRequestTestRun).toBeDefined();

    act(() => {
      settings.onSave({
        ...action.data,
        arguments: { message: "Deploy finished" },
      });
      settings.onRequestTestRun!();
    });

    expect(screen.queryByTestId("step-settings")).not.toBeInTheDocument();
    expect(screen.getByTestId("run-workflow-modal")).toBeInTheDocument();
    expect(screen.getByTestId("run-trigger-id")).toHaveTextContent(
      "manual-trigger-1",
    );
    expect(harness.onRunUpdate).toHaveBeenLastCalledWith(true);
    // What was typed is kept for the run.
    expect(
      getStoredNodes(harness).find((node: Node<WorkflowNodeRenderData>) => {
        return node.id === action.id;
      })?.data.arguments,
    ).toEqual({ message: "Deploy finished" });
  });

  test("the run panel of a workflow with no trigger offers Add Trigger, which opens the trigger panel in its place", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);
    const harness: BuilderHarness = renderBuilder({
      initialNodes: [placeholder, action],
      showRunModal: true,
    });

    expect(screen.getByTestId("run-workflow-modal")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "Add Trigger from the run panel" }),
    );

    expect(screen.queryByTestId("run-workflow-modal")).not.toBeInTheDocument();
    expect(harness.onRunUpdate).toHaveBeenLastCalledWith(false);
    // The panel the dashed card and the toolbar's Add Trigger open.
    expect(screen.getByTestId("picker-Trigger")).toBeInTheDocument();
    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();

    // Choosing a trigger there takes the dashed card's place, as from either.
    fireEvent.click(
      screen.getByRole("button", { name: `Choose ${TRIGGER_METADATA.title}` }),
    );

    expect(screen.queryByTestId("picker-Trigger")).not.toBeInTheDocument();
    expect(
      getStoredNodes(harness).map((node: Node<WorkflowNodeRenderData>) => {
        return node.data.nodeType === NodeType.PlaceholderNode
          ? "placeholder"
          : node.data.id;
      }),
    ).toEqual(["write-log-1", "manual-trigger-1"]);
  });

  test("someone who may not run the workflow is never offered one", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);

    renderBuilder({
      initialNodes: [action, trigger],
      runsAreTestRuns: true,
      runDisabledReason:
        "Running this workflow takes permission to run it. You need one of these permissions: Project Owner, Project Admin, Run Workflow.",
    });

    fireEvent.click(screen.getByTestId(`workflow-node-${action.id}`));

    expect(getSettingsProps().onRequestTestRun).toBeUndefined();
  });
});

describe("Workflow builder: keyboard delete, placeholder protection, splice & drag-to-drop", () => {
  test("prevents deleting the trigger placeholder via onNodesChange and onNodesDelete", () => {
    const placeholder: Node = getPlaceholderTriggerNode();
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);

    const harness: BuilderHarness = renderBuilder({
      initialNodes: [placeholder, action],
    });

    // Placeholder is rendered non-deletable for ReactFlow.
    expect(
      getRenderedNodes().find((n: Node) => {
        return n.id === placeholder.id;
      })?.deletable,
    ).toBe(false);

    act(() => {
      mockFlowProps?.onNodesChange?.([{ id: placeholder.id, type: "remove" }]);
      mockFlowProps?.onNodesDelete?.([placeholder]);
    });

    const stored: Array<Node<WorkflowNodeRenderData>> = getStoredNodes(harness);
    expect(
      stored.some((n: Node<WorkflowNodeRenderData>) => {
        return n.data.nodeType === NodeType.PlaceholderNode;
      }),
    ).toBe(true);
    expect(stored).toHaveLength(2);
  });

  test("restores a clickable placeholder trigger when deleting the last trigger via keyboard (onNodesDelete + onNodesChange)", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA, 2);
    const edge: Edge = {
      id: "edge-trigger-action",
      source: trigger.id,
      sourceHandle: "out",
      target: action.id,
      targetHandle: "in",
    };

    const harness: BuilderHarness = renderBuilder({
      initialNodes: [trigger, action],
      initialEdges: [edge],
    });

    // ReactFlow calls onNodesDelete right before onNodesChange(remove).
    act(() => {
      mockFlowProps?.onNodesDelete?.([trigger]);
      mockFlowProps?.onNodesChange?.([{ id: trigger.id, type: "remove" }]);
    });

    const stored: Array<Node<WorkflowNodeRenderData>> = getStoredNodes(harness);
    const placeholders: Array<Node<WorkflowNodeRenderData>> = stored.filter(
      (n: Node<WorkflowNodeRenderData>) => {
        return n.data.nodeType === NodeType.PlaceholderNode;
      },
    );

    expect(placeholders).toHaveLength(1);
    expect(
      stored.some((n: Node<WorkflowNodeRenderData>) => {
        return n.id === trigger.id;
      }),
    ).toBe(false);
    expect(
      stored.some((n: Node<WorkflowNodeRenderData>) => {
        return n.id === action.id;
      }),
    ).toBe(true);
    expect(mockFlowProps?.edges).toHaveLength(0);
  });

  test("restores placeholder trigger when deleting the last trigger through onNodesChange alone", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);

    const harness: BuilderHarness = renderBuilder({
      initialNodes: [trigger],
    });

    act(() => {
      mockFlowProps?.onNodesChange?.([{ id: trigger.id, type: "remove" }]);
    });

    const stored: Array<Node<WorkflowNodeRenderData>> = getStoredNodes(harness);
    expect(stored).toHaveLength(1);
    expect(stored[0]?.data.nodeType).toBe(NodeType.PlaceholderNode);
  });

  test("inline edge splice opens ComponentsModal and rewires source -> newStep -> target", () => {
    const trigger: Node<NodeDataProp> = {
      ...makeNode(TRIGGER_METADATA),
      position: { x: 160, y: 100 },
    };
    const action: Node<NodeDataProp> = {
      ...makeNode(ACTION_METADATA, 1),
      position: { x: 160, y: 420 },
    };
    const originalEdge: Edge = {
      id: "edge-1",
      source: trigger.id,
      sourceHandle: "out",
      target: action.id,
      targetHandle: "in",
    };

    const harness: BuilderHarness = renderBuilder({
      initialNodes: [trigger, action],
      initialEdges: [originalEdge],
    });

    act(() => {
      mockCanvasActions?.onSpliceEdge?.(originalEdge.id);
    });

    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
    chooseAction();

    const storedNodes: Array<Node<WorkflowNodeRenderData>> =
      getStoredNodes(harness);
    const splicedNode: Node<WorkflowNodeRenderData> | undefined =
      storedNodes.find((n: Node<WorkflowNodeRenderData>) => {
        return n.data.id === "write-log-2";
      });

    expect(splicedNode).toBeDefined();
    // Placed neatly at the snapped midpoint between source and target.
    expect(splicedNode?.position).toEqual({ x: 160, y: 256 });

    const calls: Array<Array<unknown>> = harness.onUpdated.mock.calls;
    const storedEdges: Array<Edge> = calls[
      calls.length - 1
    ]?.[1] as Array<Edge>;

    expect(
      storedEdges.some((e: Edge) => {
        return e.id === originalEdge.id;
      }),
    ).toBe(false);
    expect(storedEdges).toHaveLength(2);
    expect(storedEdges).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          source: trigger.id,
          sourceHandle: "out",
          target: splicedNode?.id,
          targetHandle: "in",
        }),
        expect.objectContaining({
          source: splicedNode?.id,
          sourceHandle: "out",
          target: action.id,
          targetHandle: "in",
        }),
      ]),
    );
  });

  test("dragging from an output port onto empty canvas opens ComponentsModal, places step at drop coords, and auto-connects", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);

    const harness: BuilderHarness = renderBuilder({
      initialNodes: [trigger],
    });

    mockScreenToFlowPosition.mockReturnValue({ x: 528, y: 384 });
    const pane: HTMLElement = screen.getByTestId("workflow-canvas");

    act(() => {
      mockFlowProps?.onConnectStart?.({} as React.MouseEvent, {
        nodeId: trigger.id,
        handleId: "out",
        handleType: "source",
      });
      mockFlowProps?.onConnectEnd?.({
        target: pane,
        clientX: 528,
        clientY: 384,
      } as unknown as MouseEvent);
    });

    expect(screen.getByTestId("picker-Component")).toBeInTheDocument();
    chooseAction();

    const storedNodes: Array<Node<WorkflowNodeRenderData>> =
      getStoredNodes(harness);
    const createdNode: Node<WorkflowNodeRenderData> | undefined =
      storedNodes.find((n: Node<WorkflowNodeRenderData>) => {
        return n.data.id === "write-log-1";
      });

    expect(createdNode).toBeDefined();
    // Centered horizontally on drop x (528 - 256/2 = 400) and snapped to 16px grid.
    expect(createdNode?.position).toEqual({ x: 400, y: 384 });

    const calls: Array<Array<unknown>> = harness.onUpdated.mock.calls;
    const storedEdges: Array<Edge> = calls[
      calls.length - 1
    ]?.[1] as Array<Edge>;

    expect(storedEdges).toHaveLength(1);
    expect(storedEdges[0]).toEqual(
      expect.objectContaining({
        source: trigger.id,
        sourceHandle: "out",
        target: createdNode?.id,
        targetHandle: "in",
      }),
    );
  });

  test("completing a normal connection onto a node handle does not open ComponentsModal on connectEnd", () => {
    const trigger: Node<NodeDataProp> = makeNode(TRIGGER_METADATA);
    const action: Node<NodeDataProp> = makeNode(ACTION_METADATA);

    renderBuilder({
      initialNodes: [trigger, action],
    });

    const pane: HTMLElement = screen.getByTestId("workflow-canvas");

    act(() => {
      mockFlowProps?.onConnectStart?.({} as React.MouseEvent, {
        nodeId: trigger.id,
        handleId: "out",
        handleType: "source",
      });
      mockFlowProps?.onConnect?.({
        source: trigger.id,
        sourceHandle: "out",
        target: action.id,
        targetHandle: "in",
      });
      mockFlowProps?.onConnectEnd?.({
        target: pane,
        clientX: 300,
        clientY: 300,
      } as unknown as MouseEvent);
    });

    expect(screen.queryByTestId("picker-Component")).not.toBeInTheDocument();
  });
});

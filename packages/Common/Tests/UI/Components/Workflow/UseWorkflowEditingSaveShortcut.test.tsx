import useWorkflowEditing, {
  UseWorkflowEditingResult,
} from "../../../../UI/Components/Workflow/UseWorkflowEditing";
import { WorkflowSaveState } from "../../../../UI/Components/Workflow/WorkflowStatusBar";
import Toast from "../../../../UI/Utils/Toast";
import IconProp from "../../../../Types/Icon/IconProp";
import ComponentMetadata, {
  ComponentType,
  NodeType,
} from "../../../../Types/Workflow/Component";
import { SavedWorkflowGraph } from "../../../../Utils/Workflow/WorkflowGraphSnapshot";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import "@testing-library/jest-dom";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import React, { FunctionComponent, useEffect } from "react";
import { Edge, Node } from "reactflow";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const TRIGGER_METADATA: ComponentMetadata = {
  id: "manual",
  title: "Manual",
  description: "Start manually",
  category: "Trigger",
  iconProp: IconProp.Bolt,
  componentType: ComponentType.Trigger,
  arguments: [],
  returnValues: [],
  inPorts: [],
  outPorts: [{ id: "out", title: "Out", description: "" }],
};

jest.mock("../../../../UI/Components/Workflow/Utils", () => {
  return {
    loadComponentsAndCategories: () => {
      return {
        components: [TRIGGER_METADATA],
        categories: [],
      };
    },
  };
});

const makeNode: (id: string, x: number) => Node = (
  id: string,
  x: number,
): Node => {
  return {
    id,
    type: "node",
    position: { x, y: 100 },
    data: {
      id: `manual-${id}`,
      internalId: `runner-${id}`,
      nodeType: NodeType.Node,
      componentType: ComponentType.Trigger,
      metadataId: TRIGGER_METADATA.id,
      metadata: TRIGGER_METADATA,
      error: "",
      arguments: {},
      returnValues: {},
    },
  };
};

interface HarnessProps {
  isEnabled?: boolean;
  save: (graph: SavedWorkflowGraph) => Promise<number>;
  onResult: (result: UseWorkflowEditingResult) => void;
}

const Harness: FunctionComponent<HarnessProps> = (
  props: HarnessProps,
): null => {
  const result: UseWorkflowEditingResult = useWorkflowEditing({
    isEnabled: props.isEnabled ?? true,
    save: async (graph: SavedWorkflowGraph): Promise<number> => {
      return await props.save(graph);
    },
    describeError: (err: unknown): string => {
      return err instanceof Error ? err.message : String(err);
    },
    onError: (): void => {},
  });

  useEffect(() => {
    props.onResult(result);
  });

  return null;
};

describe("useWorkflowEditing: Cmd/Ctrl+S immediate autosave flush", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    Toast.dismissAll();
  });

  afterEach(() => {
    cleanup();
    Toast.dismissAll();
    jest.useRealTimers();
  });

  test("flushes the 1000ms autosave buffer immediately on Cmd/Ctrl+S, prevents default, and shows subtle Saved feedback", async () => {
    const saveMock: MockFunction = getJestMockFunction().mockResolvedValue(2);
    let latest: UseWorkflowEditingResult | null = null;

    render(
      <Harness
        save={saveMock as unknown as (g: SavedWorkflowGraph) => Promise<number>}
        onResult={(res: UseWorkflowEditingResult) => {
          latest = res;
        }}
      />,
    );

    const initialNodes: Array<Node> = [makeNode("n1", 100)];
    const movedNodes: Array<Node> = [makeNode("n1", 260)];
    const edges: Array<Edge> = [];

    act(() => {
      latest!.start({ nodes: initialNodes, edges }, 1);
    });

    // Make an edit — sits in the 1000ms autosave buffer without saving yet.
    act(() => {
      latest!.onCanvasUpdated(movedNodes, edges);
    });

    expect(saveMock).not.toHaveBeenCalled();
    expect(latest!.saveStatus.state).toBe(WorkflowSaveState.Saving);

    // Press Cmd+S BEFORE the 1000ms debounce timer elapses.
    const event: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "s",
      metaKey: true,
      cancelable: true,
      bubbles: true,
    });

    await act(async () => {
      document.dispatchEvent(event);
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(event.defaultPrevented).toBe(true);
    expect(saveMock).toHaveBeenCalledTimes(1);
    expect(latest!.saveStatus.state).toBe(WorkflowSaveState.Saved);
    expect(latest!.saveStatus.hasUnsavedChanges).toBe(false);
    expect(Toast.getToasts()).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          title: "Saved",
          dataTestId: "workflow-saved-toast",
        }),
      ]),
    );
  });

  test("does not claim Saved when a Cmd/Ctrl+S flush fails", async () => {
    const saveMock: MockFunction = getJestMockFunction().mockRejectedValue(
      new Error("Server unavailable"),
    );
    let latest: UseWorkflowEditingResult | null = null;

    render(
      <Harness
        save={saveMock as unknown as (g: SavedWorkflowGraph) => Promise<number>}
        onResult={(res: UseWorkflowEditingResult) => {
          latest = res;
        }}
      />,
    );

    act(() => {
      latest!.start({ nodes: [makeNode("n1", 100)], edges: [] }, 1);
      latest!.onCanvasUpdated([makeNode("n1", 300)], []);
    });

    await act(async () => {
      fireEvent.keyDown(document, { key: "s", ctrlKey: true });
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(saveMock).toHaveBeenCalledTimes(1);
    expect(latest!.saveStatus.state).toBe(WorkflowSaveState.Error);
    expect(Toast.getToasts()).toHaveLength(0);
  });

  test("confirms Saved on an already-clean workflow without issuing a redundant save request", async () => {
    const saveMock: MockFunction = getJestMockFunction().mockResolvedValue(2);
    let latest: UseWorkflowEditingResult | null = null;

    render(
      <Harness
        save={saveMock as unknown as (g: SavedWorkflowGraph) => Promise<number>}
        onResult={(res: UseWorkflowEditingResult) => {
          latest = res;
        }}
      />,
    );

    act(() => {
      latest!.start({ nodes: [makeNode("n1", 100)], edges: [] }, 1);
    });

    expect(latest!.saveStatus.state).toBe(WorkflowSaveState.Idle);

    await act(async () => {
      fireEvent.keyDown(document, { key: "s", ctrlKey: true });
      await Promise.resolve();
    });

    expect(saveMock).not.toHaveBeenCalled();
    expect(latest!.saveStatus.state).toBe(WorkflowSaveState.Saved);
    expect(Toast.getToasts()).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          title: "Saved",
        }),
      ]),
    );
  });

  test("ignores Cmd/Ctrl+S when editing is disabled (view-only)", async () => {
    const saveMock: MockFunction = getJestMockFunction().mockResolvedValue(2);
    let latest: UseWorkflowEditingResult | null = null;

    render(
      <Harness
        isEnabled={false}
        save={saveMock as unknown as (g: SavedWorkflowGraph) => Promise<number>}
        onResult={(res: UseWorkflowEditingResult) => {
          latest = res;
        }}
      />,
    );

    act(() => {
      latest!.start({ nodes: [makeNode("n1", 100)], edges: [] }, 1);
    });

    const event: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "s",
      metaKey: true,
      cancelable: true,
      bubbles: true,
    });

    await act(async () => {
      document.dispatchEvent(event);
      await Promise.resolve();
    });

    expect(event.defaultPrevented).toBe(false);
    expect(saveMock).not.toHaveBeenCalled();
    expect(Toast.getToasts()).toHaveLength(0);
  });
});

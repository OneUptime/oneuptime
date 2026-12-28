import Button, { ButtonSize, ButtonStyleType } from "../Button/Button";
import WorkflowComponent from "./Component";
import {
  WorkflowCanvasActions,
  WorkflowCanvasActionsContext,
} from "./WorkflowCanvasActions";
import WorkflowEdge, {
  WorkflowEdgeData,
  WorkflowEdgePresentation,
  getWorkflowEdgePresentation,
} from "./WorkflowEdge";
import ComponentSettingsModal, {
  RunStepOptions,
} from "./ComponentSettingsModal";
import ComponentsModal from "./ComponentsModal";
import RunModal, { WorkflowRunOptions } from "./RunModal";
import {
  WORKFLOW_NODE_WIDTH,
  WorkflowCanvasNode,
  WorkflowCanvasRect,
  WorkflowCanvasViewport,
  autoLayoutWorkflowNodes,
  getNewWorkflowNodePosition,
  getViewportToRevealNode,
  getViewportToRevealTrigger,
} from "./NodePlacement";
import {
  LintGraphEdge,
  LintGraphNode,
  WorkflowLintResult,
  lintWorkflowGraph,
} from "./GraphLint";
import {
  WorkflowNodeExecutionOverlay,
  WorkflowNodeIssueSummary,
  WorkflowNodeRenderData,
  buildNodeExecutionOverlays,
  buildNodeIssueSummaries,
  findStepNodeToOpen,
} from "./GraphLintSummary";
import {
  StepGraphEdge,
  StepGraphNode,
  StepValueSources,
  getStepValueSources,
} from "./ValuePicker/StepGraph";
import { loadComponentsAndCategories } from "./Utils";
import { getWorkflowAddButton } from "./WorkflowAddButton";
import { WorkflowViewOnlyContext } from "./WorkflowViewOnly";
import {
  ConnectionGraphEdge,
  ConnectionGraphNode,
  dropConnectionsFromMissingOutputs,
  getOutputConnections,
} from "./OutputConnections";
import { OutputConnections } from "./Switch/SwitchModel";
import Dictionary from "../../../Types/Dictionary";
import { VoidFunction } from "../../../Types/FunctionTypes";
import IconProp from "../../../Types/Icon/IconProp";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ComponentMetadata, {
  ComponentCategory,
  ComponentType,
  NodeDataProp,
  NodeType,
  Port,
} from "../../../Types/Workflow/Component";
import {
  getComponentOutPorts,
  getNewStepArguments,
  hasOutPortsFromSettings,
} from "../../../Types/Workflow/ComponentOutPorts";
import { getNewPageStepArguments } from "../../../Types/Workflow/Components/OnCallPageNewStep";
import { WorkflowStepTrace } from "../../../Types/Workflow/StepTrace";
import { renameComponentReferencesInValue } from "../../../Types/Workflow/TemplateSyntax";
import React, {
  FunctionComponent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ReactFlow, {
  Background,
  BackgroundVariant,
  Connection,
  Controls,
  Edge,
  EdgeTypes,
  MarkerType,
  MiniMap,
  Node,
  NodeChange,
  NodeTypes,
  OnConnect,
  OnConnectEnd,
  OnConnectStart,
  OnConnectStartParams,
  OnNodesDelete,
  Panel,
  ProOptions,
  ReactFlowInstance,
  ReactFlowState,
  Viewport,
  XYPosition,
  addEdge,
  applyNodeChanges,
  getConnectedEdges,
  updateEdge,
  useEdgesState,
  useNodesState,
  useReactFlow,
  useStore,
  useStoreApi,
} from "reactflow";
// 👇 you need to import the reactflow styles
import "reactflow/dist/style.css";

type GetPlaceholderTriggerNodeFunction = () => Node;

export const getPlaceholderTriggerNode: GetPlaceholderTriggerNodeFunction =
  (): Node => {
    return {
      id: ObjectID.generate().toString(),
      type: "node",
      position: { x: 100, y: 100 },
      data: {
        metadata: {
          iconProp: IconProp.Bolt,
          componentType: ComponentType.Trigger,
          title: "Trigger",
          description: "Choose what starts this workflow",
        },
        metadataId: "",
        internalId: "",
        nodeType: NodeType.PlaceholderNode,
        id: "",
        error: "",
      },
    };
  };

const nodeTypes: NodeTypes = {
  node: WorkflowComponent,
};

const edgeTypes: EdgeTypes = {
  smoothstep: WorkflowEdge,
  workflowEdge: WorkflowEdge,
};

const isPlaceholderNode: (node: Node) => boolean = (node: Node): boolean => {
  return (node.data as NodeDataProp)?.nodeType === NodeType.PlaceholderNode;
};

const isTriggerOrPlaceholderNode: (node: Node) => boolean = (
  node: Node,
): boolean => {
  const data: NodeDataProp | undefined = node.data as NodeDataProp | undefined;

  return Boolean(
    data &&
      (data.nodeType === NodeType.PlaceholderNode ||
        data.componentType === ComponentType.Trigger ||
        data.metadata?.componentType === ComponentType.Trigger),
  );
};

type PendingComponentInsert =
  | {
      kind: "splice";
      edgeId: string;
    }
  | {
      kind: "connect-from-port";
      sourceNodeId: string;
      sourceHandleId: string | null;
      position: XYPosition;
    };

const edgeStyle: React.CSSProperties = {
  strokeWidth: "2px",
  stroke: "var(--ou-chart-tick, #94a3b8)",
  color: "var(--ou-chart-tick, #94a3b8)",
};

const selectedEdgeStyle: React.CSSProperties = {
  strokeWidth: "2.5px",
  stroke: "#6366f1",
  color: "#6366f1",
};

type GetEdgeDefaultPropsFunction = (selected: boolean) => JSONObject;

export const getEdgeDefaultProps: GetEdgeDefaultPropsFunction = (
  selected: boolean,
): JSONObject => {
  return {
    type: "smoothstep",
    animated: selected,
    markerEnd: {
      type: MarkerType.ArrowClosed,
      color: selected
        ? selectedEdgeStyle.color?.toString() || ""
        : edgeStyle.color?.toString() || "",
      width: 20,
      height: 20,
    },
    style: selected ? { ...selectedEdgeStyle } : { ...edgeStyle },
  };
};

type PrefersReducedMotionFunction = () => boolean;

const prefersReducedMotion: PrefersReducedMotionFunction = (): boolean => {
  try {
    return Boolean(
      typeof window !== "undefined" &&
        window.matchMedia &&
        window.matchMedia("(prefers-reduced-motion: reduce)").matches,
    );
  } catch {
    return false;
  }
};

/*
 * How many animation frames to keep trying to focus a step that was just
 * added. react-flow keeps a new step hidden until it has measured it, which
 * takes a frame or two, and a hidden element cannot take focus.
 */
const MAX_FOCUS_ATTEMPTS: number = 60;

type GetCanvasOverlaysFunction = (
  canvas: HTMLElement,
) => Array<WorkflowCanvasRect>;

/*
 * Where the minimap and the zoom buttons sit over the canvas, measured from
 * the inside of its border, which is where react-flow's own coordinates
 * start.
 */
const getCanvasOverlays: GetCanvasOverlaysFunction = (
  canvas: HTMLElement,
): Array<WorkflowCanvasRect> => {
  const canvasBox: DOMRect = canvas.getBoundingClientRect();

  return Array.from(
    canvas.querySelectorAll<HTMLElement>(
      ".react-flow__minimap, .react-flow__controls",
    ),
  ).map((overlay: HTMLElement): WorkflowCanvasRect => {
    const box: DOMRect = overlay.getBoundingClientRect();

    return {
      left: box.left - canvasBox.left - canvas.clientLeft,
      top: box.top - canvasBox.top - canvas.clientTop,
      width: box.width,
      height: box.height,
    };
  });
};

/*
 * Once the canvas has opened and fitted the workflow, brings the trigger
 * into view if the fit left it off screen (getViewportToRevealTrigger): a
 * workflow too big to fit at the smallest zoom is fitted on its middle,
 * with the trigger above the top edge. Drawn inside ReactFlow, whose store
 * says when its first fit is done; it draws nothing.
 */
const RevealTriggerOnOpen: FunctionComponent<{
  canvasRef: React.MutableRefObject<HTMLDivElement | null>;
}> = (props: {
  canvasRef: React.MutableRefObject<HTMLDivElement | null>;
}): null => {
  const isFitDone: boolean = useStore((state: ReactFlowState): boolean => {
    return state.fitViewOnInitDone;
  });
  const store: ReturnType<typeof useStoreApi> = useStoreApi();
  const { setViewport } = useReactFlow();
  const hasRevealed: React.MutableRefObject<boolean> = useRef<boolean>(false);

  useEffect(() => {
    if (!isFitDone || hasRevealed.current) {
      return;
    }

    hasRevealed.current = true;

    const state: ReactFlowState = store.getState();
    const [x, y, zoom] = state.transform;
    const canvas: HTMLDivElement | null = props.canvasRef.current;

    const nextViewport: WorkflowCanvasViewport | null =
      getViewportToRevealTrigger({
        nodes: state.getNodes().map((node: Node): WorkflowCanvasNode => {
          return {
            position: node.positionAbsolute || node.position,
            width: node.width,
            height: node.height,
            isTrigger:
              node.data?.metadata?.componentType === ComponentType.Trigger,
          };
        }),
        viewport: { x: x, y: y, zoom: zoom },
        canvasSize: { width: state.width, height: state.height },
        overlays: canvas ? getCanvasOverlays(canvas) : [],
      });

    if (nextViewport) {
      // On open, nothing to follow: no animation.
      setViewport(nextViewport);
    }
  }, [isFitDone]);

  return null;
};

export interface ComponentProps {
  initialNodes: Array<Node>;
  initialEdges: Array<Edge>;
  onWorkflowUpdated: (nodes: Array<Node>, edges: Array<Edge>) => void;
  /*
   * The toolbar's add button was pressed. It opens the panel the button
   * names (WorkflowAddButton): Add Trigger while the canvas has no trigger,
   * Add Component once it has one.
   */
  showComponentsPickerModal: boolean;
  showRunModal: boolean;
  /*
   * Told, with false, when an add panel closes - Add Trigger or Add
   * Component, whatever opened it - so the page clears its request and the
   * button opens a panel again the next time it is pressed.
   */
  onComponentPickerModalUpdate: (isModalShown: boolean) => void;
  workflowId: ObjectID;
  onRunModalUpdate: (isModalShown: boolean) => void;
  onRun: (
    trigger: NodeDataProp,
    options?: WorkflowRunOptions | undefined,
  ) => void;
  /*
   * Starts a new run with what an earlier run started with, which the Run
   * Workflow panel offers for its last run (RunAgain/RunAgainFromLastRun).
   */
  onRunAgain?: ((runId: string) => Promise<void>) | undefined;
  /*
   * A run started from the Run Workflow panel will be a test run: the
   * workflow is turned off (and not archived, which no run gets past). The
   * panel says so before anything runs (RunModal).
   */
  runsAreTestRuns?: boolean | undefined;
  /** Run one component on its own. */
  onRunStep?:
    | ((component: NodeDataProp, options?: RunStepOptions | undefined) => void)
    | undefined;
  /**
   * Optional run step trace to display as a canvas execution overlay (pass,
   * simulated, failed, or skipped badges and step durations on each node).
   */
  executionOverlayTrace?: WorkflowStepTrace | null | undefined;
  /*
   * Why "Run just this step" is locked for this user - it takes permission
   * to edit the workflow (WorkflowRunGate) - or undefined when it is not.
   */
  runStepDisabledReason?: string | undefined;
  /*
   * Why Run Workflow is locked for this user (WorkflowRunGate), or undefined
   * when it is not. A step's value picker offers a test run only when not.
   */
  runDisabledReason?: string | undefined;
  webhookSecretKey?: string | undefined;
  /**
   * Whether the user may read the webhook secret key; the builder only loads
   * it when they may. Handed to the Webhook trigger's settings.
   */
  canSeeWebhookSecretKey?: boolean | undefined;
  /**
   * Gives the workflow a new webhook secret key: Reset URL in the Webhook
   * trigger's settings. Resolves once the new key is saved.
   */
  onResetWebhookSecretKey?: (() => Promise<void>) | undefined;
  /**
   * The key the Incoming Email trigger's address is built from, whether the
   * user may read it (the builder only loads it when they may), and what
   * gives the workflow a new one: Reset address, or the first address of a
   * workflow that has none. Handed to the Incoming Email trigger's settings.
   */
  incomingEmailSecretKey?: string | undefined;
  canSeeIncomingEmailSecretKey?: boolean | undefined;
  onResetIncomingEmailSecretKey?: (() => Promise<void>) | undefined;
  /**
   * Called whenever the static checks over the graph are recomputed, so the
   * page around the canvas can show a count and decide what to do about it.
   */
  onLintResultChange?: ((result: WorkflowLintResult) => void) | undefined;
  /**
   * A react-flow node id whose settings should be opened. The issues panel
   * lives outside the canvas but its whole point is fixing a step, and this is
   * how it gets the builder there.
   */
  openStepForNodeId?: string | null | undefined;
  /**
   * Called once the request above has been handled — whether or not the node
   * was still in the graph — so the page can clear it and ask again later.
   */
  onStepOpened?: (() => void) | undefined;
  /*
   * Why the reader may not change this workflow (WorkflowRunGate's edit
   * gate), or undefined when they may. Given one, the canvas is a view
   * (WorkflowViewOnly): nothing moves, connects or is deleted, no add panel
   * opens, and a step opens to be read, not changed. The page saves
   * nothing either.
   */
  editDisabledReason?: string | undefined;
  /*
   * A graph for the canvas to show in place of its own - a step of Undo or
   * Redo, a version restored, what Ask AI saved - drawn when its revision
   * changes, where the canvas is: the view stays as it was. The canvas then
   * reports it like any graph it draws (onWorkflowUpdated).
   */
  graphToShow?: WorkflowGraphToShow | null | undefined;
  /*
   * How tall the canvas is, as CSS: the builder's, under its toolbar, unless
   * given (a version's preview, in a dialog).
   */
  canvasHeight?: string | undefined;
}

export interface WorkflowGraphToShow {
  // A new number for every graph handed over.
  revision: number;
  nodes: Array<Node>;
  edges: Array<Edge>;
}

const Workflow: FunctionComponent<ComponentProps> = (props: ComponentProps) => {
  /*
   * A view for someone who may not change the workflow (WorkflowViewOnly).
   * Read through a ref too, by the handlers react-flow keeps from the first
   * render.
   */
  const isViewOnly: boolean = Boolean(props.editDisabledReason);
  const isViewOnlyRef: React.MutableRefObject<boolean> =
    useRef<boolean>(isViewOnly);
  isViewOnlyRef.current = isViewOnly;

  const [allComponentMetadata, setAllComponentMetadata] = useState<
    Array<ComponentMetadata>
  >([]);
  const [allComponentCategories, setAllComponentCategories] = useState<
    Array<ComponentCategory>
  >([]);

  useEffect(() => {
    const value: {
      components: Array<ComponentMetadata>;
      categories: Array<ComponentCategory>;
    } = loadComponentsAndCategories();

    setAllComponentCategories(value.categories);
    setAllComponentMetadata(value.components);
  }, []);

  /*
   * The same arrays every time a picker opens: it organises and indexes the
   * catalog once per array (ComponentPicker), so only the first opening
   * pays for that.
   */
  const actionComponents: Array<ComponentMetadata> = useMemo(() => {
    return allComponentMetadata.filter((comp: ComponentMetadata) => {
      return comp.componentType === ComponentType.Component;
    });
  }, [allComponentMetadata]);

  const triggerComponents: Array<ComponentMetadata> = useMemo(() => {
    return allComponentMetadata.filter((comp: ComponentMetadata) => {
      return comp.componentType === ComponentType.Trigger;
    });
  }, [allComponentMetadata]);

  const edgeUpdateSuccessful: any = useRef(true);
  const flowInstance: React.MutableRefObject<ReactFlowInstance | null> =
    useRef<ReactFlowInstance | null>(null);
  const canvasRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  /*
   * Pending insertion target when the component picker was opened from an
   * edge's midpoint "+" splice button or by dragging from an output port onto
   * empty canvas space.
   */
  const pendingInsertRef: React.MutableRefObject<PendingComponentInsert | null> =
    useRef<PendingComponentInsert | null>(null);
  const connectingFromRef: React.MutableRefObject<{
    nodeId: string;
    handleId: string | null;
  } | null> = useRef<{ nodeId: string; handleId: string | null } | null>(null);
  const didConnectRef: React.MutableRefObject<boolean> = useRef<boolean>(false);
  /*
   * The react-flow id of a step that was just added and should take the
   * keyboard focus once the canvas has drawn it. See the effect further down.
   */
  const nodeIdToFocusRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const [showComponentSettingsModal, setShowComponentSettingsModal] =
    useState<boolean>(false);
  const [selectedNodeData, setSelectedNodeData] = useState<NodeDataProp | null>(
    null,
  );

  type OnNodeClickFunction = (data: NodeDataProp) => void;

  /*
   * The one way into a step's settings from the canvas: a click on the step,
   * or Enter while it has the keyboard focus. Adding a step does not open
   * them; see addToGraph.
   */
  const onNodeClick: OnNodeClickFunction = useCallback((data: NodeDataProp) => {
    // if placeholder node is clicked then show modal.

    if (data.nodeType === NodeType.PlaceholderNode) {
      // A view offers nothing to add: the card only says what is missing.
      if (isViewOnlyRef.current) {
        return;
      }

      if (data.componentType === ComponentType.Component) {
        setShowComponentsModal(true);
      } else {
        setShowTriggersModal(true);
      }
    } else {
      setShowComponentSettingsModal(true);
      setSelectedNodeData(data);
    }
  }, []);

  /*
   * The toolbar's add button opens the panel it names, read from the canvas
   * as it is when the button is pressed: Add Trigger while there is no
   * trigger (the dashed card's panel), Add Component once there is one. It
   * used to offer steps to a workflow that had nothing to start it.
   *
   * Only a change of the page's request acts. A request taken back closes
   * the panel it opened; a canvas that merely starts without one closes
   * nothing, so it never shuts a panel the dashed card opened before its
   * first effects ran.
   */
  const wasAddPanelRequestedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  useEffect(() => {
    const wasRequested: boolean = wasAddPanelRequestedRef.current;
    wasAddPanelRequestedRef.current = props.showComponentsPickerModal;

    if (!props.showComponentsPickerModal) {
      if (wasRequested) {
        pendingInsertRef.current = null;
        setShowComponentsModal(false);
        setShowTriggersModal(false);
      }

      return;
    }

    // A view adds nothing; its add button is locked, so this never comes.
    if (isViewOnlyRef.current) {
      return;
    }

    // Toolbar additions place steps via default layout, never an old splice/drop.
    pendingInsertRef.current = null;

    if (getWorkflowAddButton(nodes).componentsType === ComponentType.Trigger) {
      setShowTriggersModal(true);
    } else {
      setShowComponentsModal(true);
    }
  }, [props.showComponentsPickerModal]);

  useEffect(() => {
    if (props.showRunModal) {
      setShowRunModal(true);
    } else {
      setShowRunModal(false);
    }
  }, [props.showRunModal]);

  type DeleteNodeFunction = (id: string) => void;

  const deleteNode: DeleteNodeFunction = (id: string): void => {
    if (isViewOnlyRef.current) {
      return;
    }

    // remove the node (never delete a placeholder trigger node).
    const nodesToDelete: Array<Node> = [...nodes].filter((node: Node) => {
      return !isPlaceholderNode(node) && node.data.id === id;
    });

    if (nodesToDelete.length === 0) {
      return;
    }

    const edgeToDelete: Array<Edge> = getConnectedEdges(nodesToDelete, edges);

    setNodes((nds: Array<Node>) => {
      let nodeToUpdate: Array<Node> = nds.filter((node: Node) => {
        return isPlaceholderNode(node) || node.data.id !== id;
      });

      if (!nodeToUpdate.some(isTriggerOrPlaceholderNode)) {
        nodeToUpdate = nodeToUpdate.concat(getPlaceholderTriggerNode());
      }

      return nodeToUpdate;
    });

    setEdges((eds: Array<Edge>) => {
      return eds
        .filter((edge: Edge) => {
          const idsToDelete: Array<string> = edgeToDelete.map((e: Edge) => {
            return e.id;
          });
          return !idsToDelete.includes(edge.id);
        })
        .map((edge: Edge) => {
          return {
            ...edge,
            ...getEdgeDefaultProps(edge.selected || false),
          };
        });
    });
  };

  const [nodes, setNodes] = useNodesState(props.initialNodes);

  /*
   * Intercept ReactFlow node changes so keyboard Delete / Backspace can never
   * remove the dashed trigger placeholder, and deleting the last real trigger
   * always restores a clickable trigger placeholder automatically.
   */
  const handleNodesChange: (changes: Array<NodeChange>) => void = useCallback(
    (changes: Array<NodeChange>): void => {
      setNodes((currentNodes: Array<Node>): Array<Node> => {
        const placeholderIds: Set<string> = new Set<string>(
          currentNodes.filter(isPlaceholderNode).map((node: Node): string => {
            return node.id;
          }),
        );

        const filteredChanges: Array<NodeChange> = changes.filter(
          (change: NodeChange): boolean => {
            if (change.type === "remove") {
              if (isViewOnlyRef.current || placeholderIds.has(change.id)) {
                return false;
              }
            }

            return true;
          },
        );

        const hasRemoval: boolean = filteredChanges.some(
          (change: NodeChange): boolean => {
            return change.type === "remove";
          },
        );

        let nextNodes: Array<Node> = applyNodeChanges(
          filteredChanges,
          currentNodes,
        );

        if (hasRemoval && !nextNodes.some(isTriggerOrPlaceholderNode)) {
          nextNodes = nextNodes.concat(getPlaceholderTriggerNode());
        }

        return nextNodes;
      });
    },
    [setNodes],
  );

  const [edges, setEdges, onEdgesChange] = useEdgesState(
    props.initialEdges.map((edge: Edge) => {
      // add style.

      edge = {
        ...edge,
        ...getEdgeDefaultProps(edge.selected || false),
      };

      return edge;
    }),
  );

  const handleNodesDelete: OnNodesDelete = useCallback(
    (deletedNodes: Array<Node>): void => {
      if (isViewOnlyRef.current) {
        return;
      }

      const deletedIds: Set<string> = new Set<string>(
        deletedNodes
          .filter((node: Node): boolean => {
            return !isPlaceholderNode(node);
          })
          .map((node: Node): string => {
            return node.id;
          }),
      );

      if (deletedIds.size === 0) {
        return;
      }

      setNodes((currentNodes: Array<Node>): Array<Node> => {
        const remaining: Array<Node> = currentNodes.filter(
          (node: Node): boolean => {
            return isPlaceholderNode(node) || !deletedIds.has(node.id);
          },
        );

        if (remaining.some(isTriggerOrPlaceholderNode)) {
          return remaining;
        }

        return remaining.concat(getPlaceholderTriggerNode());
      });

      setEdges((currentEdges: Array<Edge>): Array<Edge> => {
        return currentEdges.filter((edge: Edge): boolean => {
          return !deletedIds.has(edge.source) && !deletedIds.has(edge.target);
        });
      });
    },
    [setNodes, setEdges],
  );

  /*
   * A graph handed over by the page (graphToShow), drawn once per revision.
   * The revision the canvas was opened with is drawn already: its initial
   * nodes are that graph.
   */
  const shownRevisionRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(props.graphToShow ? props.graphToShow.revision : null);

  useEffect(() => {
    const graphToShow: WorkflowGraphToShow | null | undefined =
      props.graphToShow;

    if (!graphToShow || graphToShow.revision === shownRevisionRef.current) {
      return;
    }

    shownRevisionRef.current = graphToShow.revision;

    setNodes(graphToShow.nodes);
    setEdges(
      graphToShow.edges.map((edge: Edge): Edge => {
        return {
          ...edge,
          ...getEdgeDefaultProps(false),
        } as Edge;
      }),
    );
  }, [props.graphToShow?.revision]);

  useEffect(() => {
    if (props.onWorkflowUpdated) {
      props.onWorkflowUpdated(nodes, edges);
    }
  }, [nodes, edges]);

  /*
   * Static checks over the graph, recomputed as it is edited.
   *
   * The results are deliberately NOT written back into node state. Node data is
   * what gets persisted (Builder.saveGraph sends node.data verbatim, minus
   * metadata), so storing lint output there would save today's warnings into
   * the workflow itself and show them again on reload even once they were
   * fixed. Deriving a separate array for rendering keeps the saved graph clean.
   */
  const lintResult: WorkflowLintResult = useMemo(() => {
    return lintWorkflowGraph({
      nodes: nodes as unknown as Array<LintGraphNode>,
      edges: edges as unknown as Array<LintGraphEdge>,
    });
  }, [nodes, edges]);

  useEffect(() => {
    props.onLintResultChange?.(lintResult);
  }, [lintResult]);

  /*
   * The same results sorted into what each step shows on the canvas: "Click to
   * set up" while its required settings are empty, and a badge for anything
   * else.
   */
  const issueSummariesByNodeId: Dictionary<WorkflowNodeIssueSummary> =
    useMemo(() => {
      return buildNodeIssueSummaries(lintResult.issues);
    }, [lintResult]);

  /*
   * Opening a step from outside the canvas — the issues panel naming the node
   * it is complaining about. A node that has since been deleted simply opens
   * nothing; the request is still acknowledged so the page does not sit
   * waiting for a step that no longer exists.
   */
  useEffect(() => {
    if (!props.openStepForNodeId) {
      return;
    }

    const nodeToOpen: Node | null = findStepNodeToOpen({
      nodes: nodes,
      nodeId: props.openStepForNodeId,
    });

    if (nodeToOpen) {
      setSelectedNodeData(nodeToOpen.data as NodeDataProp);
      setShowComponentSettingsModal(true);
    }

    props.onStepOpened?.();
  }, [props.openStepForNodeId]);

  /*
   * Every step, for the settings dialog. Placeholder nodes are left out: the
   * "click here to add trigger" node carries a partial metadata object - no
   * return values, no arguments, an empty id - and passing it on made every
   * consumer responsible for knowing that.
   */
  const graphComponents: Array<NodeDataProp> = useMemo(() => {
    return nodes
      .map((node: Node) => {
        return node.data as NodeDataProp;
      })
      .filter((data: NodeDataProp) => {
        return data.nodeType !== NodeType.PlaceholderNode;
      });
  }, [nodes]);

  /*
   * The steps the open step can read values from - the trigger and every
   * step before it - and the ones after it, whose values never exist yet when
   * it runs. Its value picker offers only the first.
   */
  const selectedStepValueSources: StepValueSources | undefined = useMemo(() => {
    if (!selectedNodeData) {
      return undefined;
    }

    const selectedNode: Node | undefined = nodes.find((node: Node) => {
      return (
        (node.data as NodeDataProp).internalId === selectedNodeData.internalId
      );
    });

    if (!selectedNode) {
      return undefined;
    }

    return getStepValueSources({
      nodes: nodes as unknown as Array<StepGraphNode>,
      edges: edges as unknown as Array<StepGraphEdge>,
      nodeId: selectedNode.id,
    });
  }, [nodes, edges, selectedNodeData]);

  /*
   * Where each output of the open step leads, as the canvas is now: a
   * Switch / Case's settings say it for each case, and what taking a case
   * out disconnects.
   */
  const selectedOutputConnections: OutputConnections | undefined =
    useMemo(() => {
      if (!selectedNodeData) {
        return undefined;
      }

      const selectedNode: Node | undefined = nodes.find((node: Node) => {
        return (
          (node.data as NodeDataProp).internalId === selectedNodeData.internalId
        );
      });

      if (!selectedNode) {
        return undefined;
      }

      return getOutputConnections({
        nodes: nodes as unknown as Array<ConnectionGraphNode>,
        edges: edges as unknown as Array<ConnectionGraphEdge>,
        nodeId: selectedNode.id,
      });
    }, [nodes, edges, selectedNodeData]);

  const executionOverlaysByNodeId: Dictionary<WorkflowNodeExecutionOverlay> =
    useMemo(() => {
      return buildNodeExecutionOverlays({
        trace: props.executionOverlayTrace,
        nodes: nodes,
      });
    }, [props.executionOverlayTrace, nodes]);

  const nodesToRender: Array<Node> = useMemo(() => {
    return nodes.map((node: Node) => {
      const error: string = lintResult.errorsByNodeId[node.id] || "";
      const issueSummary: WorkflowNodeIssueSummary | undefined =
        issueSummariesByNodeId[node.id];
      const executionOverlay: WorkflowNodeExecutionOverlay | undefined =
        executionOverlaysByNodeId[node.id];
      const shouldLockPlaceholderDelete: boolean =
        isPlaceholderNode(node) && node.deletable !== false;

      // Same object when there is nothing to say, so react-flow can bail early.
      if (
        !error &&
        !issueSummary &&
        !executionOverlay &&
        !node.data.error &&
        !shouldLockPlaceholderDelete
      ) {
        return node;
      }

      const data: WorkflowNodeRenderData = {
        ...(node.data as NodeDataProp),
        error: error,
        issueSummary: issueSummary,
        executionOverlay: executionOverlay,
      };

      return {
        ...node,
        ...(shouldLockPlaceholderDelete ? { deletable: false } : {}),
        data: data,
      };
    });
  }, [nodes, lintResult, issueSummariesByNodeId, executionOverlaysByNodeId]);

  const nodesById: Map<string, Node> = useMemo(() => {
    return new Map<string, Node>(
      nodes.map((node: Node): [string, Node] => {
        return [node.id, node];
      }),
    );
  }, [nodes]);

  const edgesToRender: Array<Edge<WorkflowEdgeData>> = useMemo(() => {
    return edges.map((edge: Edge): Edge<WorkflowEdgeData> => {
      const sourceNode: Node | undefined = nodesById.get(edge.source);
      const presentation: WorkflowEdgePresentation =
        getWorkflowEdgePresentation({
          sourceNode,
          sourceHandle: edge.sourceHandle,
          selected: edge.selected,
        });

      return {
        ...edge,
        type: edge.type || "smoothstep",
        markerEnd: {
          type: MarkerType.ArrowClosed,
          color: presentation.stroke,
          width: 20,
          height: 20,
        },
        style: {
          ...(edge.style || {}),
          stroke: presentation.stroke,
          strokeWidth: edge.selected ? "2.5px" : "2px",
          ...(presentation.strokeDasharray
            ? { strokeDasharray: presentation.strokeDasharray }
            : {}),
        },
        data: {
          presentation,
        },
      };
    });
  }, [edges, nodesById]);

  /*
   * A step that was just added takes the keyboard focus once the canvas has
   * drawn it, so Enter opens its settings straight away. The panel it was
   * chosen from has closed by then and focus is on nothing in particular.
   * Focus that has gone somewhere else in the meantime is left where it is.
   */
  useEffect(() => {
    if (!nodeIdToFocusRef.current) {
      return undefined;
    }

    let frame: number | null = null;
    let attempts: number = 0;

    const focusNewNode: () => void = (): void => {
      frame = null;

      const nodeId: string | null = nodeIdToFocusRef.current;
      const canvas: HTMLDivElement | null = canvasRef.current;

      if (!nodeId || !canvas) {
        return;
      }

      const activeElement: Element | null = document.activeElement;

      if (
        activeElement &&
        activeElement !== document.body &&
        !canvas.contains(activeElement)
      ) {
        nodeIdToFocusRef.current = null;
        return;
      }

      const element: HTMLElement | undefined = Array.from(
        canvas.querySelectorAll<HTMLElement>(".react-flow__node"),
      ).find((candidate: HTMLElement) => {
        return candidate.getAttribute("data-id") === nodeId;
      });

      if (element) {
        /*
         * preventScroll: focus scrolls an overflow-hidden ancestor, and
         * react-flow's pane is one, which would shift the whole drawing
         * under its own pan. The canvas has already brought the step into
         * view by panning.
         */
        element.focus({ preventScroll: true });

        if (document.activeElement === element) {
          nodeIdToFocusRef.current = null;
          return;
        }
      }

      attempts++;

      if (attempts >= MAX_FOCUS_ATTEMPTS) {
        nodeIdToFocusRef.current = null;
        return;
      }

      frame = requestAnimationFrame(focusNewNode);
    };

    focusNewNode();

    return () => {
      if (frame !== null) {
        cancelAnimationFrame(frame);
      }
    };
  }, [nodes]);

  const proOptions: ProOptions = { hideAttribution: true };

  const onConnect: OnConnect = useCallback(
    (params: any) => {
      didConnectRef.current = true;
      return setEdges((eds: Array<Edge>) => {
        return addEdge(
          {
            ...params,
            ...getEdgeDefaultProps(params.selected),
          },
          eds.map((edge: Edge) => {
            return {
              ...edge,
              ...getEdgeDefaultProps(edge.selected || false),
            };
          }),
        );
      });
    },
    [setEdges],
  );

  const onConnectStart: OnConnectStart = useCallback(
    (
      _event: React.MouseEvent | React.TouchEvent,
      params: OnConnectStartParams,
    ): void => {
      didConnectRef.current = false;

      if (
        isViewOnlyRef.current ||
        params.handleType !== "source" ||
        !params.nodeId
      ) {
        connectingFromRef.current = null;
        return;
      }

      connectingFromRef.current = {
        nodeId: params.nodeId,
        handleId: params.handleId || null,
      };
    },
    [],
  );

  const onConnectEnd: OnConnectEnd = useCallback(
    (event: MouseEvent | TouchEvent): void => {
      const pendingSource: { nodeId: string; handleId: string | null } | null =
        connectingFromRef.current;
      connectingFromRef.current = null;

      if (isViewOnlyRef.current || !pendingSource || didConnectRef.current) {
        didConnectRef.current = false;
        return;
      }

      const target: EventTarget | null = event.target;
      const targetElement: HTMLElement | null =
        target && typeof Element !== "undefined" && target instanceof Element
          ? (target as HTMLElement)
          : null;

      const isPaneDrop: boolean = Boolean(
        targetElement &&
          (targetElement.classList.contains("react-flow__pane") ||
            Boolean(targetElement.closest(".react-flow__pane"))) &&
          !targetElement.closest(".react-flow__node") &&
          !targetElement.closest(".react-flow__handle"),
      );

      if (!isPaneDrop) {
        return;
      }

      const clientPosition: XYPosition | null =
        "changedTouches" in event && event.changedTouches.length > 0
          ? {
              x: event.changedTouches[0]!.clientX,
              y: event.changedTouches[0]!.clientY,
            }
          : "clientX" in event
            ? { x: event.clientX, y: event.clientY }
            : null;

      if (!clientPosition) {
        return;
      }

      const instance: ReactFlowInstance | null = flowInstance.current;
      let flowPosition: XYPosition;

      if (instance && typeof instance.screenToFlowPosition === "function") {
        flowPosition = instance.screenToFlowPosition(clientPosition);
      } else if (instance && typeof instance.project === "function") {
        const rect: DOMRect | undefined =
          canvasRef.current?.getBoundingClientRect();
        flowPosition = instance.project({
          x: clientPosition.x - (rect?.left || 0),
          y: clientPosition.y - (rect?.top || 0),
        });
      } else {
        flowPosition = clientPosition;
      }

      const snappedPosition: XYPosition = {
        x: Math.round((flowPosition.x - WORKFLOW_NODE_WIDTH / 2) / 16) * 16,
        y: Math.round(flowPosition.y / 16) * 16,
      };

      pendingInsertRef.current = {
        kind: "connect-from-port",
        sourceNodeId: pendingSource.nodeId,
        sourceHandleId: pendingSource.handleId,
        position: snappedPosition,
      };
      setShowComponentsModal(true);
    },
    [],
  );

  const onSpliceEdge: (edgeId: string) => void = useCallback(
    (edgeId: string): void => {
      if (isViewOnlyRef.current) {
        return;
      }

      pendingInsertRef.current = {
        kind: "splice",
        edgeId,
      };
      setShowComponentsModal(true);
    },
    [],
  );

  const onEdgeUpdateStart: any = useCallback(() => {
    edgeUpdateSuccessful.current = false;
  }, []);

  const onEdgeUpdate: any = useCallback(
    (oldEdge: Edge, newConnection: Connection) => {
      edgeUpdateSuccessful.current = true;
      setEdges((eds: Array<Edge>) => {
        return updateEdge(
          {
            ...oldEdge,
            markerEnd: {
              type: MarkerType.ArrowClosed,
              color: edgeStyle.color?.toString() || "",
            },
            style: edgeStyle,
          },
          newConnection,
          eds.map((edge: Edge) => {
            return {
              ...edge,
              ...getEdgeDefaultProps(edge.selected || false),
            };
          }),
        );
      });
    },
    [],
  );

  const onEdgeUpdateEnd: any = useCallback((_props: any, edge: Edge) => {
    if (!edgeUpdateSuccessful.current) {
      setEdges((eds: Array<Edge>) => {
        return eds
          .filter((e: Edge) => {
            return e.id !== edge.id;
          })
          .map((edge: Edge) => {
            return {
              ...edge,
              ...getEdgeDefaultProps(edge.selected || false),
            };
          });
      });
    }

    edgeUpdateSuccessful.current = true;
  }, []);

  const [showComponentsModal, setShowComponentsModal] =
    useState<boolean>(false);

  const [showTriggersModal, setShowTriggersModal] = useState<boolean>(false);

  const [showRunModal, setShowRunModal] = useState<boolean>(false);
  const isModalOpen: boolean =
    showComponentsModal ||
    showTriggersModal ||
    showComponentSettingsModal ||
    showRunModal;

  /*
   * The page hears when an add panel closes, either one: the toolbar's
   * button opens Add Trigger on a canvas without a trigger, and a page that
   * never heard it close would not open anything the next time. Only the
   * closing is told. The page sets its own request when the button is
   * pressed, and a canvas that also told it every opening could chase it
   * back and forth for ever when both changed in the same render.
   */
  const wasAddPanelOpenRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  useEffect(() => {
    const isAddPanelOpen: boolean = showComponentsModal || showTriggersModal;

    if (wasAddPanelOpenRef.current && !isAddPanelOpen) {
      props.onComponentPickerModalUpdate(false);
    }

    wasAddPanelOpenRef.current = isAddPanelOpen;
  }, [showComponentsModal, showTriggersModal]);

  const refreshEdges: VoidFunction = (): void => {
    setEdges((eds: Array<Edge>) => {
      return eds.map((edge: Edge) => {
        return {
          ...edge,
          ...getEdgeDefaultProps(edge.selected || false),
        };
      });
    });
  };

  useEffect(() => {
    props.onRunModalUpdate(showRunModal);
  }, [showRunModal]);

  type RevealNodeFunction = (node: Node) => void;

  /*
   * Bring a step that was just added into view, at the zoom the builder chose
   * and only as far as it takes. See getViewportToRevealNode.
   */
  const revealNode: RevealNodeFunction = (node: Node): void => {
    const instance: ReactFlowInstance | null = flowInstance.current;

    if (!instance) {
      return;
    }

    const viewport: Viewport = instance.getViewport();
    const canvas: HTMLDivElement | null = canvasRef.current;

    const nextViewport: WorkflowCanvasViewport | null = getViewportToRevealNode(
      {
        position: node.position,
        viewport: viewport,
        canvasSize: {
          width: canvas?.clientWidth || 0,
          height: canvas?.clientHeight || 0,
        },
        overlays: canvas ? getCanvasOverlays(canvas) : [],
      },
    );

    if (!nextViewport) {
      return;
    }

    instance.setViewport(nextViewport, {
      duration: prefersReducedMotion() ? 0 : 200,
    });
  };

  type AddToGraphFunction = (componentMetadata: ComponentMetadata) => void;

  const addToGraph: AddToGraphFunction = (
    componentMetadata: ComponentMetadata,
  ) => {
    const pendingInsert: PendingComponentInsert | null =
      pendingInsertRef.current;
    pendingInsertRef.current = null;

    const metaDataId: string = componentMetadata.id;

    let hasFoundExistingId: boolean = true;
    let idCounter: number = 1;
    while (hasFoundExistingId) {
      const id: string = `${metaDataId}-${idCounter}`;

      const exitingNode: Node | undefined = nodes.find((i: Node) => {
        return i.data.id === id;
      });

      if (!exitingNode) {
        hasFoundExistingId = false;
        break;
      }

      idCounter++;
    }

    let position: XYPosition = getNewWorkflowNodePosition(
      nodes,
      componentMetadata.componentType,
    );

    if (
      pendingInsert?.kind === "connect-from-port" &&
      componentMetadata.componentType === ComponentType.Component
    ) {
      position = pendingInsert.position;
    } else if (
      pendingInsert?.kind === "splice" &&
      componentMetadata.componentType === ComponentType.Component
    ) {
      const edgeToSplice: Edge | undefined = edges.find((edge: Edge) => {
        return edge.id === pendingInsert.edgeId;
      });

      if (edgeToSplice) {
        const sourceNode: Node | undefined = nodes.find((n: Node) => {
          return n.id === edgeToSplice.source;
        });
        const targetNode: Node | undefined = nodes.find((n: Node) => {
          return n.id === edgeToSplice.target;
        });

        if (sourceNode && targetNode) {
          position = {
            x:
              Math.round((sourceNode.position.x + targetNode.position.x) / 32) *
              16,
            y:
              Math.round((sourceNode.position.y + targetNode.position.y) / 32) *
              16,
          };
        }
      }
    }

    const compToAdd: Node = {
      id: ObjectID.generate().toString(), // react-flow id
      type: "node",
      position,
      selected: true,
      data: {
        nodeType: NodeType.Node,
        id: `${metaDataId}-${idCounter}`,
        error: "",
        metadata: { ...componentMetadata },
        metadataId: componentMetadata.id,
        internalId: ObjectID.generate().toString(), // runner id
        componentType: componentMetadata.componentType,
      } as NodeDataProp,
    };

    /*
     * A step that starts with settings of its own - a Switch / Case starts
     * with two cases - has them from the moment it is on the canvas, so its
     * outputs are there to connect before it is opened.
     */
    const newStepArguments: JSONObject | null = getNewStepArguments(
      componentMetadata.id,
      componentMetadata.tableName,
    );

    if (newStepArguments) {
      (compToAdd.data as NodeDataProp).arguments = newStepArguments;
    }

    /*
     * A Page step added to a workflow that starts on an incident or an
     * alert starts as a page about that record (OnCallPageNewStep): all it
     * still asks is who to page.
     */
    const newPageStepArguments: JSONObject | null = getNewPageStepArguments({
      metadataId: componentMetadata.id,
      steps: nodes.map((node: Node): NodeDataProp => {
        return node.data as NodeDataProp;
      }),
    });

    if (newPageStepArguments) {
      (compToAdd.data as NodeDataProp).arguments = {
        ...((compToAdd.data as NodeDataProp).arguments || {}),
        ...newPageStepArguments,
      };
    }

    if (componentMetadata.componentType === ComponentType.Trigger) {
      // remove the placeholder trigger element from graph.
      setNodes((nds: Array<Node>) => {
        return nds
          .filter((node: Node) => {
            return node.data.componentType === ComponentType.Component;
          })
          .map((n: Node) => {
            return { ...n, selected: false };
          })
          .concat({ ...compToAdd } as any);
      });
    } else {
      setNodes((nds: Array<Node>) => {
        return nds
          .map((n: Node) => {
            return { ...n, selected: false };
          })
          .concat({ ...compToAdd } as any);
      });

      if (pendingInsert?.kind === "connect-from-port") {
        const firstInPortId: string | null =
          componentMetadata.inPorts?.[0]?.id || null;

        setEdges((eds: Array<Edge>): Array<Edge> => {
          return addEdge(
            {
              id: ObjectID.generate().toString(),
              source: pendingInsert.sourceNodeId,
              sourceHandle: pendingInsert.sourceHandleId,
              target: compToAdd.id,
              targetHandle: firstInPortId,
              ...getEdgeDefaultProps(false),
            },
            eds,
          );
        });
      } else if (pendingInsert?.kind === "splice") {
        const firstInPortId: string | null =
          componentMetadata.inPorts?.[0]?.id || null;
        const newStepOutPorts: Array<Port> = getComponentOutPorts({
          metadata: componentMetadata,
          arguments: (compToAdd.data as NodeDataProp).arguments,
        });
        const primaryOutPort: Port | undefined =
          newStepOutPorts.find((port: Port): boolean => {
            return (
              port.id === "out" || port.id === "success" || port.id === "yes"
            );
          }) ||
          newStepOutPorts.find((port: Port): boolean => {
            return port.id !== "error";
          }) ||
          newStepOutPorts[0];

        setEdges((eds: Array<Edge>): Array<Edge> => {
          const edgeToSplice: Edge | undefined = eds.find((edge: Edge) => {
            return edge.id === pendingInsert.edgeId;
          });

          if (!edgeToSplice) {
            return eds;
          }

          const incomingEdge: Edge = {
            id: ObjectID.generate().toString(),
            source: edgeToSplice.source,
            sourceHandle: edgeToSplice.sourceHandle ?? null,
            target: compToAdd.id,
            targetHandle: firstInPortId,
            ...getEdgeDefaultProps(false),
          } as Edge;

          const replacementEdges: Array<Edge> = [incomingEdge];

          if (primaryOutPort) {
            replacementEdges.push({
              id: ObjectID.generate().toString(),
              source: compToAdd.id,
              sourceHandle: primaryOutPort.id,
              target: edgeToSplice.target,
              targetHandle: edgeToSplice.targetHandle ?? null,
              ...getEdgeDefaultProps(false),
            } as Edge);
          }

          return [
            ...eds.filter((edge: Edge): boolean => {
              return edge.id !== edgeToSplice.id;
            }),
            ...replacementEdges,
          ];
        });
      }
    }

    /*
     * The new step lands selected and in view, and its settings stay closed
     * until it is clicked. Opening them by themselves covered the canvas the
     * moment anything was added, before the builder had seen where the step
     * went or connected it, and turned adding a few steps in a row into
     * closing a dialog after each one. A step that still needs settings says
     * "Click to set up" on the canvas instead.
     */
    revealNode(compToAdd);
    nodeIdToFocusRef.current = compToAdd.id;
  };

  type DuplicateNodeFunction = (componentId: string) => void;

  /**
   * Clones a non-trigger step with a fresh unique ID and offsets it neatly on
   * the canvas so the builder can copy configured steps in one click or Cmd/Ctrl+D.
   */
  const duplicateNode: DuplicateNodeFunction = (componentId: string): void => {
    if (isViewOnlyRef.current) {
      return;
    }

    const sourceNode: Node | undefined = nodes.find((n: Node) => {
      return (n.data as NodeDataProp)?.id === componentId;
    });

    if (
      !sourceNode ||
      (sourceNode.data as NodeDataProp).nodeType === NodeType.PlaceholderNode ||
      (sourceNode.data as NodeDataProp).componentType === ComponentType.Trigger
    ) {
      return;
    }

    const sourceData: NodeDataProp = sourceNode.data as NodeDataProp;
    const baseId: string = sourceData.metadataId || sourceData.id;
    const existingIds: Set<string> = new Set<string>(
      nodes.map((candidate: Node): string => {
        return (candidate.data as NodeDataProp)?.id || "";
      }),
    );
    let idCounter: number = 1;

    while (existingIds.has(`${baseId}-${idCounter}`)) {
      idCounter++;
    }

    const clonedArguments: JSONObject = sourceData.arguments
      ? (JSON.parse(JSON.stringify(sourceData.arguments)) as JSONObject)
      : {};

    const duplicatedNode: Node = {
      id: ObjectID.generate().toString(),
      type: "node",
      position: {
        x: Math.round((sourceNode.position.x + 48) / 16) * 16,
        y: Math.round((sourceNode.position.y + 48) / 16) * 16,
      },
      selected: true,
      data: {
        ...sourceData,
        id: `${baseId}-${idCounter}`,
        internalId: ObjectID.generate().toString(),
        arguments: clonedArguments,
        returnValues: {},
        error: "",
      } as NodeDataProp,
    };

    delete (duplicatedNode.data as WorkflowNodeRenderData).issueSummary;
    delete (duplicatedNode.data as WorkflowNodeRenderData).executionOverlay;

    setNodes((nds: Array<Node>): Array<Node> => {
      return [
        ...nds.map((n: Node): Node => {
          return { ...n, selected: false };
        }),
        duplicatedNode,
      ];
    });

    revealNode(duplicatedNode);
    nodeIdToFocusRef.current = duplicatedNode.id;
  };

  const handleAutoTidyLayout: VoidFunction = (): void => {
    if (isViewOnlyRef.current) {
      return;
    }

    setNodes((nds: Array<Node>) => {
      return autoLayoutWorkflowNodes(nds, edges);
    });

    setTimeout(() => {
      flowInstance.current?.fitView({
        maxZoom: 1,
        duration: prefersReducedMotion() ? 0 : 200,
      });
    }, 30);
  };

  type OnCanvasKeyDownFunction = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ) => void;

  /*
   * The step the keyboard is on, when the key was pressed on the step itself,
   * not something inside it or elsewhere on the canvas, and with no modifier.
   */
  const getFocusedStep: (
    event: React.KeyboardEvent<HTMLDivElement>,
  ) => Node | undefined = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ): Node | undefined => {
    if (
      event.defaultPrevented ||
      event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      event.shiftKey
    ) {
      return undefined;
    }

    const target: HTMLElement = event.target as HTMLElement;

    if (!target.classList || !target.classList.contains("react-flow__node")) {
      return undefined;
    }

    const nodeId: string | null = target.getAttribute("data-id");

    return nodesToRender.find((candidate: Node) => {
      return candidate.id === nodeId;
    });
  };

  /*
   * Enter on a step opens its settings, the way a click does. react-flow makes
   * every step a focusable button but only selects it on Enter, and a step
   * that was just added is focused for exactly this.
   */
  const onCanvasKeyDown: OnCanvasKeyDownFunction = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ): void => {
    // Cmd/Ctrl + D duplicates the selected non-trigger step.
    if (
      (event.metaKey || event.ctrlKey) &&
      !event.altKey &&
      event.key.toLowerCase() === "d" &&
      !isViewOnlyRef.current &&
      !isModalOpen
    ) {
      const selectedActionNode: Node | undefined = nodes.find((n: Node) => {
        return (
          Boolean(n.selected) &&
          (n.data as NodeDataProp).nodeType !== NodeType.PlaceholderNode &&
          (n.data as NodeDataProp).componentType !== ComponentType.Trigger
        );
      });

      if (selectedActionNode) {
        event.preventDefault();
        duplicateNode((selectedActionNode.data as NodeDataProp).id);
        return;
      }
    }

    if (event.key !== "Enter") {
      return;
    }

    const node: Node | undefined = getFocusedStep(event);

    if (!node) {
      return;
    }

    /*
     * Otherwise the Enter carries on into the settings once they have opened
     * and focused their first box, and starts a new line in it.
     */
    event.preventDefault();
    refreshEdges();
    onNodeClick(node.data as NodeDataProp);
  };

  /*
   * Space presses a step too, as it presses any button (#9223). On its way
   * up, not down: held down, Space is the canvas's pan key, which react-flow
   * hears on the page and lets go of on this same key-up - opened on the way
   * down, the settings would take that key-up away and leave the canvas
   * panning under every pointer once they close.
   */
  const onCanvasKeyUp: OnCanvasKeyDownFunction = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ): void => {
    if (event.key !== " " && event.key !== "Spacebar") {
      return;
    }

    const node: Node | undefined = getFocusedStep(event);

    if (!node) {
      return;
    }

    event.preventDefault();
    refreshEdges();
    onNodeClick(node.data as NodeDataProp);
  };

  const deleteNodeRef: React.MutableRefObject<DeleteNodeFunction> =
    useRef<DeleteNodeFunction>(deleteNode);
  deleteNodeRef.current = deleteNode;

  const duplicateNodeRef: React.MutableRefObject<DuplicateNodeFunction> =
    useRef<DuplicateNodeFunction>(duplicateNode);
  duplicateNodeRef.current = duplicateNode;

  const onRunStepRef: React.MutableRefObject<
    | ((component: NodeDataProp, options?: RunStepOptions | undefined) => void)
    | undefined
  > = useRef<
    | ((component: NodeDataProp, options?: RunStepOptions | undefined) => void)
    | undefined
  >(props.onRunStep);
  onRunStepRef.current = props.onRunStep;

  const hasOnRunStep: boolean = Boolean(props.onRunStep);

  const canvasActions: WorkflowCanvasActions = useMemo(() => {
    return {
      onConfigureNode: (data: NodeDataProp): void => {
        onNodeClick(data);
      },
      onDuplicateNode: (componentId: string): void => {
        duplicateNodeRef.current(componentId);
      },
      onDeleteNode: (componentId: string): void => {
        deleteNodeRef.current(componentId);
      },
      onRunStep: hasOnRunStep
        ? (data: NodeDataProp): void => {
            onRunStepRef.current?.(data);
          }
        : undefined,
      runStepDisabledReason: props.runStepDisabledReason,
      onSpliceEdge,
    };
  }, [onNodeClick, hasOnRunStep, props.runStepDisabledReason, onSpliceEdge]);

  return (
    <div
      ref={canvasRef}
      style={{
        height: props.canvasHeight || "calc(100vh - 220px)",
        minHeight: props.canvasHeight ? undefined : "400px",
        borderRadius: "8px",
        overflow: "hidden",
        border: "1px solid var(--ou-border-default, #e2e8f0)",
      }}
    >
      <style>
        {`
          .react-flow__minimap {
            border-radius: 8px !important;
            border: 1px solid var(--ou-border-default, #e2e8f0) !important;
            box-shadow: 0 4px 6px -1px rgba(0, 0, 0, 0.07) !important;
            overflow: hidden !important;
            background: var(--ou-surface-primary, #ffffff) !important;
          }
          .react-flow__controls {
            border-radius: 8px !important;
            border: 1px solid var(--ou-border-default, #e2e8f0) !important;
            box-shadow: 0 4px 6px -1px rgba(0, 0, 0, 0.07) !important;
            overflow: hidden !important;
          }
          .react-flow__controls-button {
            border-bottom: 1px solid var(--ou-border-subtle, #f1f5f9) !important;
            background: var(--ou-surface-primary, #ffffff) !important;
            color: var(--ou-text-secondary, #475569) !important;
            width: 32px !important;
            height: 32px !important;
          }
          .react-flow__controls-button:hover {
            background: var(--ou-surface-secondary, #f8fafc) !important;
          }
          .react-flow__controls-button svg {
            max-width: 14px !important;
            max-height: 14px !important;
          }
          .react-flow__edge:hover .react-flow__edge-path {
            stroke: #6366f1 !important;
            stroke-width: 2.5px !important;
          }
          /*
           * A dot grows where it is. React Flow centres a top or bottom dot
           * with translate(-50%, 0); a bare scale() replaced that, and the
           * dot jumped half its width to the right under the pointer.
           */
          .react-flow__handle:hover {
            transform: scale(1.3) !important;
          }
          .react-flow__handle-top:hover,
          .react-flow__handle-bottom:hover {
            transform: translate(-50%, 0) scale(1.3) !important;
          }
          .react-flow__connection-line {
            stroke: #6366f1 !important;
            stroke-width: 2px !important;
            stroke-dasharray: 5 5 !important;
          }
          @keyframes flow-dash {
            to {
              stroke-dashoffset: -10;
            }
          }
          .react-flow__edge.animated .react-flow__edge-path {
            animation: flow-dash 0.5s linear infinite !important;
            stroke-dasharray: 5 5 !important;
          }
          /*
           * react-flow removes the focus outline from steps, which leaves a
           * keyboard user with no way to see which step Enter would open.
           * Pointer focus stays unmarked, so a click draws no ring.
           */
          .react-flow__node.selectable:focus-visible {
            outline: 2px solid var(--ou-chart-focus-ring, #4f46e5) !important;
            outline-offset: 3px !important;
            border-radius: 14px;
          }
        `}
      </style>
      <WorkflowViewOnlyContext.Provider value={isViewOnly}>
        <WorkflowCanvasActionsContext.Provider value={canvasActions}>
          <ReactFlow
            onInit={(instance: ReactFlowInstance) => {
              flowInstance.current = instance;
            }}
            nodes={nodesToRender}
            edges={edgesToRender}
            fitView={true}
            fitViewOptions={{ maxZoom: 1 }}
            onEdgeClick={() => {
              refreshEdges();
            }}
            onNodeClick={(_event: React.MouseEvent, node: Node) => {
              refreshEdges();
              /*
               * Handle every node through the canvas, including newly added steps
               * and replacement trigger placeholders, without persisting callbacks.
               */
              onNodeClick(node.data as NodeDataProp);
            }}
            onKeyDown={onCanvasKeyDown}
            onKeyUp={onCanvasKeyUp}
            proOptions={proOptions}
            onNodesChange={handleNodesChange}
            onNodesDelete={handleNodesDelete}
            onEdgesChange={onEdgesChange}
            onConnect={onConnect}
            onConnectStart={onConnectStart}
            onConnectEnd={onConnectEnd}
            multiSelectionKeyCode={isModalOpen ? null : ["Meta", "Control"]}
            /*
             * A view moves, connects and deletes nothing: a step can only be
             * clicked, to read its settings.
             */
            nodesDraggable={!isViewOnly}
            nodesConnectable={!isViewOnly}
            edgesUpdatable={!isViewOnly}
            // React Flow listens on document, even while a dialog has focus.
            panActivationKeyCode={isModalOpen ? null : "Space"}
            deleteKeyCode={
              isModalOpen || isViewOnly ? null : ["Backspace", "Delete"]
            }
            selectionKeyCode={isModalOpen ? null : "Shift"}
            onEdgeUpdate={onEdgeUpdate}
            nodeTypes={nodeTypes}
            edgeTypes={edgeTypes}
            onEdgeUpdateStart={onEdgeUpdateStart}
            onEdgeUpdateEnd={onEdgeUpdateEnd}
            snapToGrid={true}
            snapGrid={[16, 16]}
            connectionLineStyle={{
              stroke: "#6366f1",
              strokeWidth: 2,
              strokeDasharray: "5 5",
            }}
            defaultEdgeOptions={{
              type: "smoothstep",
              style: { ...edgeStyle },
            }}
          >
            <MiniMap
              nodeStrokeWidth={3}
              nodeColor={(node: Node) => {
                if (
                  node.data &&
                  node.data.metadata &&
                  node.data.metadata.componentType === ComponentType.Trigger
                ) {
                  return "#f59e0b";
                }
                return "#6366f1";
              }}
              maskColor="var(--ou-flow-mask, rgba(241, 245, 249, 0.7))"
              style={{
                backgroundColor: "var(--ou-surface-primary, #ffffff)",
              }}
            />
            {/*
             * A view has nothing to unlock: the controls' lock would turn
             * dragging and connecting back on (react-flow keeps it in its own
             * store), so a view zooms and fits only.
             */}
            <Controls showInteractive={!isViewOnly} />
            {!isViewOnly && nodes.length > 1 && (
              <Panel position="top-right">
                <Button
                  title="Tidy Layout"
                  icon={IconProp.Layout}
                  buttonSize={ButtonSize.Small}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  dataTestId="workflow-tidy-layout-button"
                  onClick={handleAutoTidyLayout}
                />
              </Panel>
            )}
            <Background
              variant={BackgroundVariant.Dots}
              gap={20}
              size={1}
              color="var(--ou-chart-grid, #cbd5e1)"
            />
            <RevealTriggerOnOpen canvasRef={canvasRef} />
          </ReactFlow>
        </WorkflowCanvasActionsContext.Provider>
      </WorkflowViewOnlyContext.Provider>

      {showComponentsModal && (
        <ComponentsModal
          componentsType={ComponentType.Component}
          onCloseModal={() => {
            pendingInsertRef.current = null;
            setShowComponentsModal(false);
          }}
          categories={allComponentCategories}
          components={actionComponents}
          onComponentClick={(component: ComponentMetadata) => {
            setShowComponentsModal(false);

            addToGraph(component);
          }}
        />
      )}

      {showTriggersModal && (
        <ComponentsModal
          componentsType={ComponentType.Trigger}
          onCloseModal={() => {
            setShowTriggersModal(false);
          }}
          categories={allComponentCategories}
          components={triggerComponents}
          onComponentClick={(component: ComponentMetadata) => {
            setShowTriggersModal(false);

            addToGraph(component);
          }}
        />
      )}

      {showComponentSettingsModal && selectedNodeData && (
        <ComponentSettingsModal
          graphComponents={graphComponents}
          valueSources={selectedStepValueSources}
          workflowId={props.workflowId}
          webhookSecretKey={props.webhookSecretKey}
          canSeeWebhookSecretKey={props.canSeeWebhookSecretKey}
          onResetWebhookSecretKey={props.onResetWebhookSecretKey}
          incomingEmailSecretKey={props.incomingEmailSecretKey}
          canSeeIncomingEmailSecretKey={props.canSeeIncomingEmailSecretKey}
          onResetIncomingEmailSecretKey={props.onResetIncomingEmailSecretKey}
          /*
           * Off, and not archived: the trigger is paused, so its dialog says
           * its URL or address starts nothing until the workflow is on.
           */
          isWorkflowOff={Boolean(props.runsAreTestRuns)}
          /*
           * The value picker's "Test with Run Workflow": the settings save
           * and close, and the Run Workflow panel opens.
           */
          onRequestTestRun={
            props.runDisabledReason
              ? undefined
              : () => {
                  setShowRunModal(true);
                }
          }
          component={selectedNodeData}
          outputConnections={selectedOutputConnections}
          title={
            selectedNodeData && selectedNodeData.metadata.title
              ? selectedNodeData.metadata.title
              : "Component Properties"
          }
          onDelete={(component: NodeDataProp) => {
            deleteNode(component.id);
          }}
          onDuplicate={
            !isViewOnly &&
            selectedNodeData.componentType !== ComponentType.Trigger
              ? (component: NodeDataProp) => {
                  duplicateNode(component.id);
                }
              : undefined
          }
          /*
           * Triggers have nothing to run on their own — they are the thing
           * that starts a run, so "run just this step" is meaningless for one.
           */
          onRunStep={
            props.onRunStep &&
            selectedNodeData.componentType !== ComponentType.Trigger
              ? props.onRunStep
              : undefined
          }
          runStepDisabledReason={props.runStepDisabledReason}
          // A view: the step's settings are read, not changed.
          readOnlyReason={props.editDisabledReason}
          description={
            selectedNodeData && selectedNodeData.metadata.description
              ? selectedNodeData.metadata.description
              : "Edit Component Properties and variables here."
          }
          onClose={() => {
            setShowComponentSettingsModal(false);
          }}
          onSave={(componentData: NodeDataProp) => {
            /*
             * The settings modal was opened from the rendered node, so what
             * comes back carries whatever lint message was on it. Clear that
             * before it reaches node state — state is what gets saved, and a
             * message about today's mistake has no business being written into
             * the workflow. The same goes for the sorted summary and execution
             * overlay the canvas draws from.
             */
            const dataToStore: WorkflowNodeRenderData = {
              ...componentData,
              error: "",
            };
            delete dataToStore.issueSummary;
            delete dataToStore.executionOverlay;

            const savedNode: Node | undefined = nodes.find((n: Node) => {
              return n.data.internalId === dataToStore.internalId;
            });
            const previousComponentId: string =
              (savedNode?.data as NodeDataProp | undefined)?.id?.trim() || "";
            const nextComponentId: string = (dataToStore.id || "").trim();
            const shouldRefactorReferences: boolean =
              Boolean(previousComponentId) &&
              Boolean(nextComponentId) &&
              previousComponentId !== nextComponentId;

            setNodes((nds: Array<Node>) => {
              return nds.map((n: Node) => {
                if (n.data.internalId === dataToStore.internalId) {
                  return { ...n, data: dataToStore };
                }

                if (shouldRefactorReferences && n.data?.arguments) {
                  const refactoredArgs: JSONObject =
                    renameComponentReferencesInValue({
                      value: n.data.arguments,
                      oldComponentId: previousComponentId,
                      newComponentId: nextComponentId,
                    }) as JSONObject;

                  if (refactoredArgs !== n.data.arguments) {
                    return {
                      ...n,
                      data: {
                        ...n.data,
                        arguments: refactoredArgs,
                      },
                    };
                  }
                }

                return n;
              });
            });

            /*
             * A Switch / Case has an output per case. A case taken out in the
             * settings takes its output with it, and a connection from an
             * output that is gone would lead nowhere, so it goes too. The
             * settings said so before Save, case by case, with a way to put
             * the case back.
             */
            if (
              savedNode &&
              hasOutPortsFromSettings(dataToStore.metadata?.id)
            ) {
              const outputIds: Array<string> = getComponentOutPorts({
                metadata: dataToStore.metadata,
                arguments: dataToStore.arguments,
              }).map((port: Port): string => {
                return port.id;
              });

              setEdges((eds: Array<Edge>) => {
                const kept: Array<Edge> = dropConnectionsFromMissingOutputs({
                  edges: eds,
                  nodeId: savedNode.id,
                  outputIds: outputIds,
                });

                return kept.length === eds.length ? eds : kept;
              });
            }

            setShowComponentSettingsModal(false);
          }}
        />
      )}

      {showRunModal && (
        <RunModal
          trigger={
            (
              nodes.find((i: Node) => {
                return i.data.metadata.componentType === ComponentType.Trigger;
              }) || getPlaceholderTriggerNode()
            ).data
          }
          isTestRun={Boolean(props.runsAreTestRuns)}
          // A record trigger's record is looked up in this workflow's project.
          workflowId={props.workflowId}
          /*
           * Nothing to run without a trigger: the panel offers to add one,
           * opening the Add Trigger panel the toolbar's button and the
           * dashed card open - to whoever may change the workflow.
           */
          onAddTrigger={
            isViewOnly
              ? undefined
              : () => {
                  setShowRunModal(false);
                  setShowTriggersModal(true);
                }
          }
          onClose={() => {
            setShowRunModal(false);
          }}
          onRun={(
            trigger: NodeDataProp,
            options?: WorkflowRunOptions | undefined,
          ) => {
            if (options !== undefined) {
              props.onRun(trigger, options);
            } else {
              props.onRun(trigger);
            }
          }}
          onRunAgain={props.onRunAgain}
        />
      )}
    </div>
  );
};

export default Workflow;

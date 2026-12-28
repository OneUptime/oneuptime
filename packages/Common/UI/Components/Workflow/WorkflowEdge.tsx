import Icon from "../Icon/Icon";
import Pill, { PillSize } from "../Pill/Pill";
import { PillTone } from "../Pill/PillTone";
import Tooltip from "../Tooltip/Tooltip";
import {
  WorkflowCanvasActions,
  WorkflowCanvasActionsContext,
} from "./WorkflowCanvasActions";
import { WorkflowViewOnlyContext } from "./WorkflowViewOnly";
import IconProp from "../../../Types/Icon/IconProp";
import { NodeDataProp, Port } from "../../../Types/Workflow/Component";
import {
  getComponentOutPorts,
  isOutPortFromSettings,
} from "../../../Types/Workflow/ComponentOutPorts";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useContext,
  useState,
} from "react";
import {
  BaseEdge,
  EdgeLabelRenderer,
  EdgeProps,
  Node,
  getSmoothStepPath,
} from "reactflow";

export const WORKFLOW_EDGE_INSERT_STEP_TEXT: string =
  translationKey("Insert step");

export type WorkflowEdgeBranchKind =
  | "default"
  | "yes"
  | "no"
  | "error"
  | "success"
  | "case"
  | "branch";

export interface WorkflowEdgePresentation {
  kind: WorkflowEdgeBranchKind;
  label: string | null;
  /** True for user-authored port names (such as Switch / Case labels), shown as written. */
  isLabelFromSettings: boolean;
  pillTone: PillTone;
  stroke: string;
  strokeDasharray?: string | undefined;
}

export interface WorkflowEdgeData {
  presentation?: WorkflowEdgePresentation | undefined;
  onSplice?: ((edgeId: string) => void) | undefined;
}

const DEFAULT_EDGE_STROKE: string = "var(--ou-chart-tick, #94a3b8)";
const SELECTED_EDGE_STROKE: string = "#6366f1";
const YES_EDGE_STROKE: string = "#10b981";
const NO_EDGE_STROKE: string = "#64748b";
const ERROR_EDGE_STROKE: string = "#e11d48";
const CASE_EDGE_STROKE: string = "#6366f1";

export type GetWorkflowEdgePresentationFunction = (data: {
  sourceNode?: Node | undefined;
  sourceHandle?: string | null | undefined;
  selected?: boolean | undefined;
}) => WorkflowEdgePresentation;

/**
 * Derives concise semantic styling and branch pill metadata for an edge from
 * its source node's output ports. Single-output steps (such as a lone "out"
 * port) stay plain and unlabeled so linear flows remain uncluttered.
 */
export const getWorkflowEdgePresentation: GetWorkflowEdgePresentationFunction =
  (data: {
    sourceNode?: Node | undefined;
    sourceHandle?: string | null | undefined;
    selected?: boolean | undefined;
  }): WorkflowEdgePresentation => {
    const selected: boolean = Boolean(data.selected);
    const defaultStroke: string = selected
      ? SELECTED_EDGE_STROKE
      : DEFAULT_EDGE_STROKE;

    const nodeData: NodeDataProp | undefined = data.sourceNode?.data as
      | NodeDataProp
      | undefined;

    if (!nodeData || !nodeData.metadata) {
      return {
        kind: "default",
        label: null,
        isLabelFromSettings: false,
        pillTone: PillTone.Neutral,
        stroke: defaultStroke,
      };
    }

    const outPorts: Array<Port> = getComponentOutPorts({
      metadata: nodeData.metadata,
      arguments: nodeData.arguments,
    });

    if (outPorts.length <= 1) {
      return {
        kind: "default",
        label: null,
        isLabelFromSettings: false,
        pillTone: PillTone.Neutral,
        stroke: defaultStroke,
      };
    }

    const sourceHandle: string = data.sourceHandle || "";
    const matchedPort: Port | undefined = outPorts.find(
      (port: Port): boolean => {
        return port.id === sourceHandle;
      },
    );

    const normalizedId: string = (
      matchedPort?.id ||
      sourceHandle ||
      ""
    ).toLowerCase();

    if (!normalizedId) {
      return {
        kind: "default",
        label: null,
        isLabelFromSettings: false,
        pillTone: PillTone.Neutral,
        stroke: defaultStroke,
      };
    }

    const isFromSettings: boolean = Boolean(
      matchedPort &&
        isOutPortFromSettings({
          metadata: nodeData.metadata,
          portId: matchedPort.id,
        }),
    );

    if (normalizedId === "error") {
      return {
        kind: "error",
        label: matchedPort?.title || translationKey("Error"),
        isLabelFromSettings: false,
        pillTone: PillTone.Danger,
        stroke: selected ? SELECTED_EDGE_STROKE : ERROR_EDGE_STROKE,
        strokeDasharray: "6 4",
      };
    }

    if (normalizedId === "yes" || normalizedId === "true") {
      return {
        kind: "yes",
        label: matchedPort?.title || translationKey("Yes"),
        isLabelFromSettings: false,
        pillTone: PillTone.Success,
        stroke: selected ? SELECTED_EDGE_STROKE : YES_EDGE_STROKE,
      };
    }

    if (normalizedId === "no" || normalizedId === "false") {
      return {
        kind: "no",
        label: matchedPort?.title || translationKey("No"),
        isLabelFromSettings: false,
        pillTone: PillTone.Neutral,
        stroke: selected ? SELECTED_EDGE_STROKE : NO_EDGE_STROKE,
      };
    }

    if (normalizedId === "success") {
      return {
        kind: "success",
        label: matchedPort?.title || translationKey("Success"),
        isLabelFromSettings: false,
        pillTone: PillTone.Success,
        stroke: selected ? SELECTED_EDGE_STROKE : YES_EDGE_STROKE,
      };
    }

    if (isFromSettings) {
      return {
        kind: "case",
        label: matchedPort?.title || sourceHandle,
        isLabelFromSettings: true,
        pillTone: PillTone.Info,
        stroke: selected ? SELECTED_EDGE_STROKE : CASE_EDGE_STROKE,
      };
    }

    return {
      kind: "branch",
      label: matchedPort?.title || sourceHandle,
      isLabelFromSettings: false,
      pillTone: PillTone.Neutral,
      stroke: selected ? SELECTED_EDGE_STROKE : NO_EDGE_STROKE,
    };
  };

const WorkflowEdge: FunctionComponent<EdgeProps<WorkflowEdgeData>> = (
  props: EdgeProps<WorkflowEdgeData>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isViewOnly: boolean = useContext(WorkflowViewOnlyContext);
  const actions: WorkflowCanvasActions | null = useContext(
    WorkflowCanvasActionsContext,
  );
  const [isHovered, setIsHovered] = useState<boolean>(false);
  const [isButtonFocused, setIsButtonFocused] = useState<boolean>(false);

  const [edgePath, labelX, labelY] = getSmoothStepPath({
    sourceX: props.sourceX,
    sourceY: props.sourceY,
    sourcePosition: props.sourcePosition,
    targetX: props.targetX,
    targetY: props.targetY,
    targetPosition: props.targetPosition,
  });

  const presentation: WorkflowEdgePresentation = props.data?.presentation || {
    kind: "default",
    label: null,
    isLabelFromSettings: false,
    pillTone: PillTone.Neutral,
    stroke: props.selected ? SELECTED_EDGE_STROKE : DEFAULT_EDGE_STROKE,
  };

  const onSplice: ((edgeId: string) => void) | undefined =
    props.data?.onSplice || actions?.onSpliceEdge;
  const canSplice: boolean = !isViewOnly && Boolean(onSplice);
  const isActive: boolean = Boolean(
    isHovered || props.selected || isButtonFocused,
  );

  const resolvedStyle: React.CSSProperties = {
    ...(props.style || {}),
    stroke: presentation.stroke,
    strokeWidth: props.selected ? "2.5px" : "2px",
    ...(presentation.strokeDasharray
      ? { strokeDasharray: presentation.strokeDasharray }
      : {}),
  };

  const insertLabel: string =
    translator.translateText(WORKFLOW_EDGE_INSERT_STEP_TEXT) ||
    WORKFLOW_EDGE_INSERT_STEP_TEXT;

  return (
    <>
      <g
        data-testid={`workflow-edge-group-${props.id}`}
        data-edge-kind={presentation.kind}
        onMouseEnter={() => {
          setIsHovered(true);
        }}
        onMouseLeave={() => {
          setIsHovered(false);
        }}
      >
        <BaseEdge
          id={props.id}
          path={edgePath}
          {...(props.markerEnd ? { markerEnd: props.markerEnd } : {})}
          interactionWidth={24}
          style={resolvedStyle}
        />
      </g>

      {(presentation.label || canSplice) && (
        <EdgeLabelRenderer>
          <div
            style={{
              position: "absolute",
              transform: `translate(-50%, -50%) translate(${labelX}px, ${labelY}px)`,
              pointerEvents: "all",
            }}
            className="nodrag nopan flex items-center gap-1"
            data-testid={`workflow-edge-overlay-${props.id}`}
            onMouseEnter={() => {
              setIsHovered(true);
            }}
            onMouseLeave={() => {
              setIsHovered(false);
            }}
          >
            {presentation.label && (
              <Pill
                text={presentation.label}
                isUserContent={presentation.isLabelFromSettings}
                tone={presentation.pillTone}
                size={PillSize.Small}
                isDotHidden={true}
                dataTestId={`workflow-edge-label-${props.id}`}
              />
            )}

            {canSplice && onSplice && (
              <Tooltip text={WORKFLOW_EDGE_INSERT_STEP_TEXT}>
                <button
                  type="button"
                  aria-label={insertLabel}
                  data-testid={`workflow-edge-splice-${props.id}`}
                  onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                    event.stopPropagation();
                  }}
                  onClick={(event: React.MouseEvent<HTMLButtonElement>) => {
                    event.stopPropagation();
                    onSplice(props.id);
                  }}
                  onFocus={() => {
                    setIsButtonFocused(true);
                  }}
                  onBlur={() => {
                    setIsButtonFocused(false);
                  }}
                  style={{
                    backgroundColor: "var(--ou-surface-primary, #ffffff)",
                    borderColor: isActive
                      ? "#6366f1"
                      : "var(--ou-border-strong, #cbd5e1)",
                    color: isActive
                      ? "#4f46e5"
                      : "var(--ou-text-secondary, #475569)",
                  }}
                  className={`flex h-5 w-5 cursor-pointer items-center justify-center rounded-full border shadow-sm transition-all duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    isActive
                      ? "scale-100 opacity-100"
                      : "scale-90 opacity-0 focus-visible:scale-100 focus-visible:opacity-100"
                  }`}
                >
                  <Icon icon={IconProp.Add} className="h-3 w-3" />
                </button>
              </Tooltip>
            )}
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
};

export default WorkflowEdge;

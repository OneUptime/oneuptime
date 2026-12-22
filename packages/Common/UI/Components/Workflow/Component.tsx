import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import Icon, { ThickProp } from "../Icon/Icon";
import Pill, { PillSize } from "../Pill/Pill";
import { PillTone } from "../Pill/PillTone";
import ProviderLogoImage from "../ProviderLogo/ProviderLogoImage";
import Tooltip from "../Tooltip/Tooltip";
import { summarizeCondition } from "./Condition/ConditionModel";
import {
  WorkflowLintTone,
  WorkflowNodeExecutionOverlay,
  WorkflowNodeExecutionStatus,
  WorkflowNodeIssuePresentation,
  WorkflowNodeRenderData,
  getWorkflowNodeIssuePresentation,
} from "./GraphLintSummary";
import { formatStepDuration } from "./StepTraceViewer";
import { describeReference } from "./ValuePicker/ReferenceDescription";
import { summarizePageStep } from "./OnCall/PageStepSummary";
import { OutputLayout, getOutputLayout } from "./PortLayout";
import { summarizeSwitch } from "./Switch/SwitchModel";
import {
  WORKFLOW_NODE_NOT_SET_UP_TEXT,
  WORKFLOW_NO_TRIGGER_TEXT,
  WorkflowViewOnlyContext,
} from "./WorkflowViewOnly";
import {
  WorkflowCanvasActions,
  WorkflowCanvasActionsContext,
} from "./WorkflowCanvasActions";
import IconProp from "../../../Types/Icon/IconProp";
import {
  ComponentType,
  NodeType,
  Port,
} from "../../../Types/Workflow/Component";
import ComponentID from "../../../Types/Workflow/ComponentID";
import {
  getComponentOutPorts,
  isOutPortFromSettings,
} from "../../../Types/Workflow/ComponentOutPorts";
import React, {
  FunctionComponent,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import { getTextReadingDirectionByMostLetters } from "../../../Types/ReadingDirection";
import useTranslator from "../../Utils/UseTranslator";
import {
  Connection,
  Handle,
  Position,
  UpdateNodeInternals,
  useNodeId,
  useUpdateNodeInternals,
} from "reactflow";

export interface ComponentProps {
  data: WorkflowNodeRenderData;
  selected: boolean;
}

/** Said on a step whose required settings are still empty. */
export const WORKFLOW_NODE_SETUP_TEXT: string =
  translationKey("Click to set up");

export const WORKFLOW_NODE_ACTIONS_LABEL: string =
  translationKey("Step actions");
export const WORKFLOW_NODE_ACTION_CONFIGURE: string =
  translationKey("Configure");
export const WORKFLOW_NODE_ACTION_DUPLICATE: string =
  translationKey("Duplicate");
export const WORKFLOW_NODE_ACTION_RUN_STEP: string = translationKey("Run step");
export const WORKFLOW_NODE_ACTION_DELETE: string = translationKey("Delete");

/*
 * The most lines a step's name takes on its card: enough for nearly every
 * step there is, "On Create or Update Incident Episode" included.
 */
export const WORKFLOW_NODE_TITLE_MAX_LINES: number = 2;

type StepSummaryFunction = (data: WorkflowNodeRenderData) => string | null;

/*
 * What a set-up step does, in its own words, in place of the description
 * every step of its kind shares. An If / Else step says its condition - "If
 * environment is equal to “production”" - so a workflow can be read from the
 * canvas without opening each check. Null keeps the description.
 */
export const getStepSummary: StepSummaryFunction = (
  data: WorkflowNodeRenderData,
): string | null => {
  if (data.isPreview) {
    return null;
  }

  /*
   * A Switch / Case says what it checks and against how many cases -
   * "Checks incidentSeverity.name against 2 cases" - and its outputs below
   * are named after the cases.
   */
  if (data.metadata.id === ComponentID.Switch) {
    return summarizeSwitch(data.arguments);
  }

  /*
   * A Page step says who it pages and what about - "2 users · New alert" -
   * so a workflow that pages different people on different paths can be
   * told apart on the canvas. Null for any other step.
   */
  const pageSummary: string | null = summarizePageStep(
    data.metadata.id,
    data.arguments,
  );

  if (pageSummary) {
    return pageSummary;
  }

  if (data.metadata.id !== ComponentID.IfElse) {
    return null;
  }

  const condition: string | null = summarizeCondition({
    args: data.arguments,
    // The canvas has no list of steps: a value is named by its last part.
    describeReference: (reference: string) => {
      return describeReference(reference, {});
    },
  });

  return condition ? `If ${condition}` : null;
};

type BadgeColorScheme = {
  background: string;
  border: string;
  icon: string;
};

const ERROR_BADGE_COLORS: BadgeColorScheme = {
  background:
    "color-mix(in srgb, #ef4444 15%, var(--ou-surface-primary, #ffffff))",
  border: "1px solid rgb(248 113 113 / 45%)",
  icon: "#ef4444",
};

const WARNING_BADGE_COLORS: BadgeColorScheme = {
  background:
    "color-mix(in srgb, #f59e0b 18%, var(--ou-surface-primary, #ffffff))",
  border: "1px solid rgb(245 158 11 / 50%)",
  icon: "#d97706",
};

type CategoryColorScheme = {
  bg: string;
  border: string;
  headerBg: string;
  headerText: string;
  iconColor: string;
  selectedBorder: string;
  selectedShadow: string;
  handleBg: string;
  handleBorder: string;
};

const getCategoryColors: (
  category: string,
  componentType: ComponentType,
) => CategoryColorScheme = (
  category: string,
  componentType: ComponentType,
): CategoryColorScheme => {
  if (componentType === ComponentType.Trigger) {
    return {
      bg: "color-mix(in srgb, #f59e0b 12%, var(--ou-surface-primary, #ffffff))",
      border:
        "color-mix(in srgb, #f59e0b 38%, var(--ou-border-default, #e5e7eb))",
      headerBg: "linear-gradient(135deg, #f59e0b, #d97706)",
      headerText: "#ffffff",
      iconColor: "#ffffff",
      selectedBorder: "#f59e0b",
      selectedShadow: "0 0 0 3px rgba(245, 158, 11, 0.2)",
      handleBg: "#f59e0b",
      handleBorder: "#d97706",
    };
  }

  const lowerCategory: string = category.toLowerCase();

  if (lowerCategory.includes("condition") || lowerCategory.includes("logic")) {
    return {
      bg: "color-mix(in srgb, #a855f7 12%, var(--ou-surface-primary, #ffffff))",
      border:
        "color-mix(in srgb, #a855f7 38%, var(--ou-border-default, #e5e7eb))",
      headerBg: "linear-gradient(135deg, #a855f7, #7c3aed)",
      headerText: "#ffffff",
      iconColor: "#ffffff",
      selectedBorder: "#a855f7",
      selectedShadow: "0 0 0 3px rgba(168, 85, 247, 0.2)",
      handleBg: "#a855f7",
      handleBorder: "#7c3aed",
    };
  }

  if (lowerCategory.includes("api") || lowerCategory.includes("webhook")) {
    return {
      bg: "color-mix(in srgb, #3b82f6 12%, var(--ou-surface-primary, #ffffff))",
      border:
        "color-mix(in srgb, #3b82f6 38%, var(--ou-border-default, #e5e7eb))",
      headerBg: "linear-gradient(135deg, #3b82f6, #2563eb)",
      headerText: "#ffffff",
      iconColor: "#ffffff",
      selectedBorder: "#3b82f6",
      selectedShadow: "0 0 0 3px rgba(59, 130, 246, 0.2)",
      handleBg: "#3b82f6",
      handleBorder: "#2563eb",
    };
  }

  if (
    lowerCategory.includes("slack") ||
    lowerCategory.includes("discord") ||
    lowerCategory.includes("teams") ||
    lowerCategory.includes("telegram") ||
    // Exactly: "irc" is inside other words, such as "circuit".
    lowerCategory === "irc" ||
    lowerCategory.includes("mattermost") ||
    lowerCategory.includes("email") ||
    lowerCategory.includes("notification")
  ) {
    return {
      bg: "color-mix(in srgb, #10b981 12%, var(--ou-surface-primary, #ffffff))",
      border:
        "color-mix(in srgb, #10b981 38%, var(--ou-border-default, #e5e7eb))",
      headerBg: "linear-gradient(135deg, #10b981, #059669)",
      headerText: "#ffffff",
      iconColor: "#ffffff",
      selectedBorder: "#10b981",
      selectedShadow: "0 0 0 3px rgba(16, 185, 129, 0.2)",
      handleBg: "#10b981",
      handleBorder: "#059669",
    };
  }

  if (
    lowerCategory.includes("code") ||
    lowerCategory.includes("javascript") ||
    lowerCategory.includes("custom")
  ) {
    return {
      bg: "color-mix(in srgb, #ef4444 12%, var(--ou-surface-primary, #ffffff))",
      border:
        "color-mix(in srgb, #ef4444 38%, var(--ou-border-default, #e5e7eb))",
      headerBg: "linear-gradient(135deg, #ef4444, #dc2626)",
      headerText: "#ffffff",
      iconColor: "#ffffff",
      selectedBorder: "#ef4444",
      selectedShadow: "0 0 0 3px rgba(239, 68, 68, 0.2)",
      handleBg: "#ef4444",
      handleBorder: "#dc2626",
    };
  }

  if (lowerCategory.includes("json") || lowerCategory.includes("util")) {
    return {
      bg: "color-mix(in srgb, #22c55e 12%, var(--ou-surface-primary, #ffffff))",
      border:
        "color-mix(in srgb, #22c55e 38%, var(--ou-border-default, #e5e7eb))",
      headerBg: "linear-gradient(135deg, #22c55e, #16a34a)",
      headerText: "#ffffff",
      iconColor: "#ffffff",
      selectedBorder: "#22c55e",
      selectedShadow: "0 0 0 3px rgba(34, 197, 94, 0.2)",
      handleBg: "#22c55e",
      handleBorder: "#16a34a",
    };
  }

  if (
    lowerCategory.includes("schedule") ||
    lowerCategory.includes("cron") ||
    lowerCategory.includes("timer")
  ) {
    return {
      bg: "color-mix(in srgb, #f97316 12%, var(--ou-surface-primary, #ffffff))",
      border:
        "color-mix(in srgb, #f97316 38%, var(--ou-border-default, #e5e7eb))",
      headerBg: "linear-gradient(135deg, #f97316, #ea580c)",
      headerText: "#ffffff",
      iconColor: "#ffffff",
      selectedBorder: "#f97316",
      selectedShadow: "0 0 0 3px rgba(249, 115, 22, 0.2)",
      handleBg: "#f97316",
      handleBorder: "#ea580c",
    };
  }

  /*
   * The Page steps: the one colour on the canvas that means a phone rings.
   * Exactly "on-call": the on-call resources' own steps ("On-Call Policy")
   * are database steps like any other.
   */
  if (lowerCategory === "on-call") {
    return {
      bg: "color-mix(in srgb, #ec4899 12%, var(--ou-surface-primary, #ffffff))",
      border:
        "color-mix(in srgb, #ec4899 38%, var(--ou-border-default, #e5e7eb))",
      headerBg: "linear-gradient(135deg, #ec4899, #db2777)",
      headerText: "#ffffff",
      iconColor: "#ffffff",
      selectedBorder: "#ec4899",
      selectedShadow: "0 0 0 3px rgba(236, 72, 153, 0.2)",
      handleBg: "#ec4899",
      handleBorder: "#db2777",
    };
  }

  // Default / database models
  return {
    bg: "var(--ou-surface-secondary, #f8fafc)",
    border: "var(--ou-border-default, #e2e8f0)",
    headerBg: "linear-gradient(135deg, #6366f1, #4f46e5)",
    headerText: "#ffffff",
    iconColor: "#ffffff",
    selectedBorder: "#6366f1",
    selectedShadow: "0 0 0 3px rgba(99, 102, 241, 0.2)",
    handleBg: "#6366f1",
    handleBorder: "#4f46e5",
  };
};

type GetPortPositionFunction = (
  portCount: number,
  totalPorts: number,
  isLabel: boolean,
) => React.CSSProperties;

const getPortPosition: GetPortPositionFunction = (
  portCount: number,
  totalPorts: number,
  isLabel: boolean,
): React.CSSProperties => {
  if (portCount === 1 && totalPorts === 1) {
    return isLabel ? { left: 120 } : {};
  }

  if (portCount === 1 && totalPorts === 2) {
    return { left: isLabel ? 70 : 80 };
  }

  if (portCount === 2 && totalPorts === 2) {
    return { left: isLabel ? 170 : 180 };
  }

  if (portCount === 1 && totalPorts === 3) {
    return { left: isLabel ? 40 : 50 };
  }

  if (portCount === 2 && totalPorts === 3) {
    return isLabel ? { left: 120 } : {};
  }

  if (portCount === 3 && totalPorts === 3) {
    return { left: isLabel ? 200 : 210 };
  }

  return {};
};

const Node: FunctionComponent<ComponentProps> = (props: ComponentProps) => {
  const translator: Translator = useTranslator();
  const [isHovering, setIsHovering] = useState<boolean>(false);
  const [isQuickActionsFocused, setIsQuickActionsFocused] =
    useState<boolean>(false);
  /*
   * The canvas is a view for someone who may not change the workflow
   * (WorkflowViewOnly): its cards say what is there, never what to click.
   */
  const isViewOnly: boolean = useContext(WorkflowViewOnlyContext);
  const canvasActions: WorkflowCanvasActions | null = useContext(
    WorkflowCanvasActionsContext,
  );
  const updateNodeInternals: UpdateNodeInternals = useUpdateNodeInternals();
  // The card's react-flow id, which react-flow tells every card it draws.
  const nodeId: string | null = useNodeId();

  /*
   * The outputs as the step is set up now: a Switch / Case has one per case,
   * named after it, and Default.
   */
  const outPorts: Array<Port> = getComponentOutPorts({
    metadata: props.data.metadata,
    arguments: props.data.arguments,
  });

  const outputLayout: OutputLayout = getOutputLayout(
    outPorts.map((port: Port): string => {
      return port.title || "";
    }),
  );

  /*
   * React Flow measures where a card's dots are when it first draws the
   * card, and again only when the card changes size. A case added, removed
   * or moved changes the dots without always changing the size, and a
   * connection drawn from a dot it has not measured goes nowhere. So it is
   * told to measure again whenever the outputs change.
   */
  const outputsSignature: string = `${outPorts
    .map((port: Port): string => {
      return port.id;
    })
    .join("|")}#${outputLayout.widerCardWidth || 0}`;
  const measuredOutputsRef: React.MutableRefObject<string> =
    useRef<string>(outputsSignature);

  useEffect(() => {
    if (measuredOutputsRef.current === outputsSignature) {
      return;
    }

    measuredOutputsRef.current = outputsSignature;

    if (nodeId) {
      updateNodeInternals(nodeId);
    }
  }, [outputsSignature]);

  const colors: CategoryColorScheme = getCategoryColors(
    props.data.metadata.category || "",
    props.data.metadata.componentType,
  );

  /*
   * A card hears no click or key of its own. react-flow draws each step in a
   * focusable button (role="button", tabIndex 0) around this card: a click on
   * it, or Enter or Space while the keyboard is on it, opens the step's
   * settings - or, on the trigger placeholder, the trigger picker - through
   * the canvas (Workflow's onNodeClick, onCanvasKeyDown and onCanvasKeyUp,
   * #9223).
   */

  // Placeholder node
  if (props.data.nodeType === NodeType.PlaceholderNode) {
    /*
     * On a view, the card says the workflow has no trigger: nothing is
     * offered, so it neither looks nor reacts like something to press.
     */
    const isHighlighted: boolean = isHovering && !isViewOnly;

    return (
      <div
        className={isViewOnly ? "cursor-default" : "cursor-pointer"}
        data-testid="workflow-trigger-placeholder"
        onMouseOver={() => {
          setIsHovering(true);
        }}
        onMouseOut={() => {
          setIsHovering(false);
        }}
        style={{
          width: "16rem",
          borderRadius: "12px",
          border: `2px dashed ${
            isHighlighted
              ? "var(--ou-text-subtle, #94a3b8)"
              : "var(--ou-border-strong, #cbd5e1)"
          }`,
          backgroundColor: isHighlighted
            ? "var(--ou-surface-secondary, #f8fafc)"
            : "var(--ou-surface-primary, #ffffff)",
          padding: "1.5rem",
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          justifyContent: "center",
          gap: "0.75rem",
          transition: "all 0.2s ease",
          minHeight: "7rem",
        }}
      >
        <div
          style={{
            width: "2.5rem",
            height: "2.5rem",
            borderRadius: "50%",
            backgroundColor: isHighlighted
              ? "var(--ou-border-default, #e2e8f0)"
              : "var(--ou-surface-tertiary, #f1f5f9)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            transition: "all 0.2s ease",
          }}
        >
          <Icon
            icon={isViewOnly ? IconProp.Bolt : IconProp.Add}
            style={{
              color: isHighlighted
                ? "var(--ou-text-muted, #64748b)"
                : "var(--ou-text-subtle, #94a3b8)",
              width: "1.25rem",
              height: "1.25rem",
              transition: "all 0.2s ease",
            }}
          />
        </div>
        <p
          style={{
            color: isHighlighted
              ? "var(--ou-text-muted, #64748b)"
              : "var(--ou-text-subtle, #94a3b8)",
            fontSize: "0.8125rem",
            fontWeight: 500,
            textAlign: "center",
            margin: 0,
            transition: "all 0.2s ease",
          }}
        >
          {isViewOnly
            ? translator.translateText(WORKFLOW_NO_TRIGGER_TEXT)
            : translator.translateText(props.data.metadata.description) ||
              translator.translateText("Click to add trigger")}
        </p>
      </div>
    );
  }

  // Regular node
  const issues: WorkflowNodeIssuePresentation =
    getWorkflowNodeIssuePresentation({
      issueSummary: props.data.issueSummary,
      error: props.data.error,
    });

  const hasError: boolean = issues.badgeTone === WorkflowLintTone.Error;
  const badgeColors: BadgeColorScheme = hasError
    ? ERROR_BADGE_COLORS
    : WARNING_BADGE_COLORS;
  const showsIssueBadge: boolean =
    !props.data.isPreview && issues.badgeTone !== WorkflowLintTone.Clean;

  const stepSummary: string | null = getStepSummary(props.data);
  const executionOverlay: WorkflowNodeExecutionOverlay | undefined = !props.data
    .isPreview
    ? props.data.executionOverlay
    : undefined;

  const executionPillTone: PillTone | undefined = executionOverlay
    ? executionOverlay.status === WorkflowNodeExecutionStatus.Failed
      ? PillTone.Danger
      : executionOverlay.status === WorkflowNodeExecutionStatus.Simulated
        ? PillTone.Info
        : executionOverlay.status === WorkflowNodeExecutionStatus.Passed
          ? PillTone.Success
          : PillTone.Neutral
    : undefined;

  const executionStatusLabel: string = executionOverlay
    ? executionOverlay.status === WorkflowNodeExecutionStatus.Failed
      ? translationKey("Failed")
      : executionOverlay.status === WorkflowNodeExecutionStatus.Simulated
        ? translationKey("Simulated")
        : executionOverlay.status === WorkflowNodeExecutionStatus.Passed
          ? translationKey("Passed")
          : translationKey("Skipped")
    : "";

  const executionDurationText: string =
    executionOverlay && typeof executionOverlay.durationInMs === "number"
      ? formatStepDuration(executionOverlay.durationInMs, translator)
      : "";

  /*
   * The step's name and what it does in the reader's language, where the
   * step catalogue has their words - as the component picker writes them
   * (PickerItems) and the step's settings title them - so a step reads the
   * same on the canvas as where it was picked. The card showed the
   * catalogue's English on every page. Words a language has not translated
   * yet stay the catalogue's English.
   */
  const stepTitle: string =
    translator.translateText(props.data.metadata.title) ||
    props.data.metadata.title;
  const stepDescription: string =
    translator.translateText(props.data.metadata.description) ||
    props.data.metadata.description;

  const isTriggerNode: boolean =
    props.data.metadata.componentType === ComponentType.Trigger;
  const showQuickActions: boolean =
    !props.data.isPreview &&
    !isViewOnly &&
    Boolean(canvasActions) &&
    (isHovering || props.selected || isQuickActionsFocused);
  const canDuplicateNode: boolean = !isTriggerNode;
  const canShowRunStepAction: boolean =
    !isTriggerNode && Boolean(canvasActions?.onRunStep);

  return (
    <div
      className="cursor-pointer"
      onMouseEnter={() => {
        setIsHovering(true);
      }}
      onMouseLeave={() => {
        setIsHovering(false);
      }}
      style={{
        width: outputLayout.widerCardWidth
          ? `${outputLayout.widerCardWidth}px`
          : "16rem",
        borderRadius: "12px",
        border: `2px solid ${
          hasError
            ? "#fca5a5"
            : props.selected
              ? colors.selectedBorder
              : isHovering
                ? colors.selectedBorder
                : colors.border
        }`,
        backgroundColor: "var(--ou-surface-primary, #ffffff)",
        overflow: "visible",
        boxShadow: props.selected
          ? `var(--ou-card-shadow-selected, ${colors.selectedShadow})`
          : isHovering
            ? "var(--ou-card-shadow-hover, 0 8px 25px -5px rgba(0, 0, 0, 0.1), 0 4px 10px -6px rgba(0, 0, 0, 0.05))"
            : "var(--ou-card-shadow, 0 1px 3px 0 rgba(0, 0, 0, 0.07), 0 1px 2px -1px rgba(0, 0, 0, 0.05))",
        transition: "all 0.2s ease",
        transform: isHovering ? "translateY(-1px)" : "none",
        position: "relative",
      }}
    >
      {/* Floating hover/selection quick-action bar */}
      {showQuickActions && canvasActions && (
        <div
          className="nodrag nopan"
          style={{
            position: "absolute",
            bottom: "100%",
            left: "50%",
            transform: "translateX(-50%)",
            paddingBottom: "8px",
            zIndex: 20,
          }}
        >
          <div
            role="toolbar"
            aria-label={translator.translateText(WORKFLOW_NODE_ACTIONS_LABEL)}
            data-testid="workflow-node-quick-actions"
            onFocus={() => {
              setIsQuickActionsFocused(true);
            }}
            onBlur={(event: React.FocusEvent<HTMLDivElement>) => {
              if (
                !event.currentTarget.contains(
                  event.relatedTarget as globalThis.Node | null,
                )
              ) {
                setIsQuickActionsFocused(false);
              }
            }}
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "2px",
              padding: "3px",
              borderRadius: "8px",
              border: "1px solid var(--ou-border-default, #e2e8f0)",
              backgroundColor: "var(--ou-surface-primary, #ffffff)",
              boxShadow:
                "var(--ou-card-shadow-hover, 0 4px 12px -2px rgba(0, 0, 0, 0.12))",
            }}
          >
            <Tooltip text={WORKFLOW_NODE_ACTION_CONFIGURE}>
              <button
                type="button"
                aria-label={translator.translateText(
                  WORKFLOW_NODE_ACTION_CONFIGURE,
                )}
                data-testid="workflow-node-action-configure"
                className="nodrag nopan inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-gray-600 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                  event.stopPropagation();
                }}
                onClick={(event: React.MouseEvent<HTMLButtonElement>) => {
                  event.stopPropagation();
                  canvasActions.onConfigureNode(props.data);
                }}
              >
                <Icon icon={IconProp.Settings} className="h-3.5 w-3.5" />
              </button>
            </Tooltip>

            {canDuplicateNode && (
              <Tooltip text={WORKFLOW_NODE_ACTION_DUPLICATE}>
                <button
                  type="button"
                  aria-label={translator.translateText(
                    WORKFLOW_NODE_ACTION_DUPLICATE,
                  )}
                  data-testid="workflow-node-action-duplicate"
                  className="nodrag nopan inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-gray-600 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                    event.stopPropagation();
                  }}
                  onClick={(event: React.MouseEvent<HTMLButtonElement>) => {
                    event.stopPropagation();
                    canvasActions.onDuplicateNode(props.data.id);
                  }}
                >
                  <Icon icon={IconProp.Copy} className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
            )}

            {canShowRunStepAction && (
              <Tooltip
                text={
                  canvasActions.runStepDisabledReason ||
                  WORKFLOW_NODE_ACTION_RUN_STEP
                }
                isTextTranslated={Boolean(canvasActions.runStepDisabledReason)}
              >
                <button
                  type="button"
                  aria-label={translator.translateText(
                    WORKFLOW_NODE_ACTION_RUN_STEP,
                  )}
                  data-testid="workflow-node-action-run-step"
                  disabled={Boolean(canvasActions.runStepDisabledReason)}
                  className={`nodrag nopan inline-flex h-7 w-7 items-center justify-center rounded-md text-gray-600 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${getHandDrawnButtonStateClassName(
                    {
                      isLocked: Boolean(canvasActions.runStepDisabledReason),
                      hoverClassName:
                        "cursor-pointer hover:bg-gray-100 hover:text-gray-900",
                    },
                  )}`}
                  onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                    event.stopPropagation();
                  }}
                  onClick={(event: React.MouseEvent<HTMLButtonElement>) => {
                    event.stopPropagation();

                    if (canvasActions.runStepDisabledReason) {
                      return;
                    }

                    canvasActions.onRunStep?.(props.data);
                  }}
                >
                  <Icon icon={IconProp.Play} className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
            )}

            <Tooltip text={WORKFLOW_NODE_ACTION_DELETE}>
              <button
                type="button"
                aria-label={translator.translateText(
                  WORKFLOW_NODE_ACTION_DELETE,
                )}
                data-testid="workflow-node-action-delete"
                className="nodrag nopan inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-gray-600 transition-colors hover:bg-red-50 hover:text-red-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                  event.stopPropagation();
                }}
                onClick={(event: React.MouseEvent<HTMLButtonElement>) => {
                  event.stopPropagation();
                  canvasActions.onDeleteNode(props.data.id);
                }}
              >
                <Icon icon={IconProp.Trash} className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
          </div>
        </div>
      )}
      {/* In Ports (top handles) */}
      {!props.data.isPreview &&
        props.data.metadata.componentType !== ComponentType.Trigger && (
          <div>
            {props.data.metadata.inPorts &&
              props.data.metadata.inPorts.length > 0 &&
              props.data.metadata.inPorts.map((port: Port, i: number) => {
                return (
                  <Handle
                    key={i}
                    type="target"
                    id={port.id}
                    onConnect={(_params: Connection) => {}}
                    isConnectable={true}
                    position={Position.Top}
                    style={{
                      background: colors.handleBg,
                      height: "10px",
                      width: "10px",
                      border: `2px solid ${colors.handleBorder}`,
                      top: "-5px",
                      transition: "all 0.15s ease",
                      ...getPortPosition(
                        i + 1,
                        props.data.metadata.inPorts.length,
                        false,
                      ),
                    }}
                  />
                );
              })}
          </div>
        )}

      {/*
        Problem indicator: red for an error, amber for a warning, as the
        toolbar and the issues panel colour them. Hover it to read what is
        actually wrong. Empty required settings are not on it: those are the
        "Click to set up" prompt below.
      */}
      {showsIssueBadge && (
        <Tooltip text={issues.badgeText}>
          <div
            data-testid="workflow-node-issue-badge"
            data-tone={issues.badgeTone}
            style={{
              position: "absolute",
              top: "8px",
              right: "8px",
              zIndex: 10,
              width: "22px",
              height: "22px",
              borderRadius: "50%",
              backgroundColor: badgeColors.background,
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              border: badgeColors.border,
            }}
          >
            <Icon
              icon={IconProp.Alert}
              style={{
                color: badgeColors.icon,
                width: "0.75rem",
                height: "0.75rem",
              }}
              thick={ThickProp.Thick}
            />
          </div>
        </Tooltip>
      )}

      {/*
        Header bar with gradient. With the problem indicator in its corner,
        the name stops short of it rather than running under it.
      */}
      <div
        style={{
          background: colors.headerBg,
          padding: showsIssueBadge
            ? "0.625rem 1.875rem 0.625rem 0.875rem"
            : "0.625rem 0.875rem",
          display: "flex",
          alignItems: "center",
          gap: "0.5rem",
          borderRadius: "10px 10px 0 0",
        }}
      >
        {/*
          A step that talks to another product (Slack, Discord) shows that
          product's official mark where any other step shows its icon: on
          the same tile, in the header's icon colour, so the canvas reads as
          one set of steps.
        */}
        {(props.data.metadata.logo || props.data.metadata.iconProp) && (
          <div
            style={{
              width: "1.75rem",
              height: "1.75rem",
              borderRadius: "6px",
              backgroundColor: "rgba(255, 255, 255, 0.2)",
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              flexShrink: 0,
            }}
          >
            {props.data.metadata.logo ? (
              <span
                data-testid="workflow-node-mark"
                style={{ color: colors.iconColor, display: "inline-flex" }}
              >
                <ProviderLogoImage
                  logo={props.data.metadata.logo}
                  size={14}
                  isBare={true}
                  isDecorative={true}
                  colorClassName="text-current"
                />
              </span>
            ) : props.data.metadata.iconProp ? (
              <Icon
                icon={props.data.metadata.iconProp}
                style={{
                  color: colors.iconColor,
                  width: "0.875rem",
                  height: "0.875rem",
                }}
              />
            ) : null}
          </div>
        )}
        {/*
          The step's name, on up to two lines. On one line, "On Create or
          Update Incident" and "On Create or Update Incident Episode" were
          both "On Create or Update Incid…", and so were most of the steps of
          a model with a long name. A name longer still ends in "…", and is
          said whole on hover.
        */}
        <span
          data-testid="workflow-node-title"
          title={stepTitle}
          /*
           * Read the way most of its words are written, as the description
           * below is: the card itself is laid out as the canvas is, left to
           * right, in every language.
           */
          dir={getTextReadingDirectionByMostLetters(stepTitle) || undefined}
          style={{
            color: colors.headerText,
            fontSize: "0.8125rem",
            fontWeight: 600,
            letterSpacing: "0.01em",
            lineHeight: "1.125rem",
            minWidth: 0,
            overflow: "hidden",
            overflowWrap: "anywhere",
            display: "-webkit-box",
            WebkitLineClamp: WORKFLOW_NODE_TITLE_MAX_LINES,
            WebkitBoxOrient: "vertical",
          }}
        >
          {stepTitle}
        </span>
      </div>

      {/* Body */}
      <div
        style={{
          padding: "0.75rem 0.875rem",
          backgroundColor: colors.bg,
          minHeight: "3rem",
          borderRadius: outPorts.length === 0 ? "0 0 10px 10px" : undefined,
        }}
      >
        {/* Component ID badge */}
        {!props.data.isPreview && props.data.id && (
          <div
            style={{
              display: "inline-flex",
              alignItems: "center",
              backgroundColor: "var(--ou-surface-primary, #ffffff)",
              border: "1px solid var(--ou-border-default, #e2e8f0)",
              borderRadius: "6px",
              padding: "0.125rem 0.5rem",
              marginBottom: "0.5rem",
            }}
          >
            <span
              style={{
                color: "var(--ou-text-muted, #64748b)",
                fontSize: "0.6875rem",
                fontWeight: 500,
                fontFamily:
                  'ui-monospace, SFMono-Regular, "SF Mono", Menlo, monospace',
              }}
            >
              {props.data.id.trim()}
            </span>
          </div>
        )}

        {/* Description, or what this step does when it can say */}
        <p
          data-testid={
            stepSummary ? "workflow-node-summary" : "workflow-node-description"
          }
          title={stepSummary || undefined}
          /*
           * Read the way most of its words are written: a step's English
           * description keeps its full stop at its end on a Persian page, and
           * a Persian summary that starts with a field's name - "environment
           * را با ۲ حالت مقایسه می‌کند" - still reads from the right, where
           * its first letter would read it left to right.
           */
          dir={
            getTextReadingDirectionByMostLetters(
              stepSummary || stepDescription,
            ) || undefined
          }
          style={{
            color: "var(--ou-text-muted, #64748b)",
            fontSize: "0.75rem",
            lineHeight: "1.125rem",
            margin: 0,
            display: "-webkit-box",
            WebkitLineClamp: 2,
            WebkitBoxOrient: "vertical",
            overflow: "hidden",
          }}
        >
          {stepSummary || stepDescription}
        </p>

        {/*
          Settings no longer open by themselves when a step is added, so a
          step that cannot run until it is set up says how to get there.
          Hover it for which settings are still empty.
        */}
        {!props.data.isPreview && issues.needsSetup && (
          <Tooltip text={issues.setupHint}>
            <div
              data-testid="workflow-node-setup-hint"
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "0.375rem",
                marginTop: "0.625rem",
                padding: "0.1875rem 0.5rem 0.1875rem 0.375rem",
                borderRadius: "9999px",
                border: `1px dashed ${colors.selectedBorder}`,
                backgroundColor: "var(--ou-surface-primary, #ffffff)",
                color: "var(--ou-text-secondary, #475569)",
                fontSize: "0.6875rem",
                fontWeight: 600,
                lineHeight: "1rem",
                whiteSpace: "nowrap",
              }}
            >
              <Icon
                icon={IconProp.Settings}
                style={{
                  color: colors.selectedBorder,
                  width: "0.75rem",
                  height: "0.75rem",
                  flexShrink: 0,
                }}
              />
              <span>
                {translator.translateText(
                  isViewOnly
                    ? WORKFLOW_NODE_NOT_SET_UP_TEXT
                    : WORKFLOW_NODE_SETUP_TEXT,
                )}
              </span>
            </div>
          </Tooltip>
        )}

        {/* Canvas Execution Overlay: pass / simulated / failed / skipped badge & duration */}
        {executionOverlay && executionPillTone && (
          <div
            className="mt-2 flex flex-wrap items-center gap-1.5"
            data-testid="workflow-node-execution-overlay"
            data-execution-status={executionOverlay.status}
          >
            <Pill
              tone={executionPillTone}
              text={executionStatusLabel}
              size={PillSize.Small}
              tooltip={executionOverlay.errorMessage}
              isTooltipUserContent={Boolean(executionOverlay.errorMessage)}
            />
            {executionDurationText && (
              <span
                className="text-xs tabular-nums text-gray-500"
                data-testid="workflow-node-execution-duration"
              >
                {executionDurationText}
              </span>
            )}
          </div>
        )}
      </div>

      {/*
        Out ports: the names in equal columns along the bottom, each right
        above its dot.
      */}
      {!props.data.isPreview && outPorts.length > 0 && (
        <>
          {/* Port labels */}
          <div
            data-testid="workflow-node-outputs"
            style={{
              borderTop: `1px solid ${colors.border}`,
              padding: "0.375rem 0",
              display: "flex",
              backgroundColor: "var(--ou-surface-primary, #ffffff)",
              borderRadius: "0 0 10px 10px",
            }}
          >
            {outPorts.map((port: Port) => {
              return (
                <div
                  key={port.id}
                  style={{
                    flex: "1 1 0",
                    minWidth: 0,
                    padding: "0 0.375rem",
                    textAlign: "center",
                  }}
                >
                  <Tooltip text={port.description || ""}>
                    <span
                      data-testid="workflow-node-output"
                      data-port-id={port.id}
                      style={{
                        display: "inline-block",
                        maxWidth: "100%",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                        verticalAlign: "bottom",
                        color: "var(--ou-text-subtle, #94a3b8)",
                        fontSize: "0.6875rem",
                        fontWeight: 500,
                      }}
                    >
                      {/*
                       * The step's own outputs - Success, Error, Yes, No -
                       * in the reader's words; a Switch / Case's cases are
                       * named in the person's own, as written.
                       */}
                      {isOutPortFromSettings({
                        metadata: props.data.metadata,
                        portId: port.id,
                      })
                        ? port.title
                        : translator.translateText(port.title) || port.title}
                    </span>
                  </Tooltip>
                </div>
              );
            })}
          </div>

          {/* Bottom handles, each in the middle of its name's column */}
          <div>
            {outPorts.map((port: Port, i: number) => {
              return (
                <Handle
                  key={port.id}
                  type="source"
                  id={port.id}
                  onConnect={(_params: Connection) => {}}
                  isConnectable={true}
                  position={Position.Bottom}
                  style={{
                    background: colors.handleBg,
                    height: "10px",
                    width: "10px",
                    border: `2px solid ${colors.handleBorder}`,
                    bottom: "-5px",
                    /*
                     * Only the hover grows smoothly. A dot that moves - a
                     * case added, removed or dragged elsewhere - jumps to
                     * its place at once: React Flow measures where the dots
                     * are as soon as they change, and a dot measured half
                     * way through a glide sent its connections out of where
                     * it had been.
                     */
                    transition: "transform 0.15s ease",
                    left: `${outputLayout.dotLeftPercents[i]}%`,
                  }}
                />
              );
            })}
          </div>
        </>
      )}
    </div>
  );
};

export default Node;

/*
 * A step's card on the workflow canvas, and what it says about the step.
 *
 * Settings no longer open by themselves when a step is added, so the card is
 * where a builder learns a step still needs setting up. Pinned here:
 *   - "Click to set up" while required settings are empty, with which ones
 *     on hover, and no red badge for that alone;
 *   - a badge for anything else the checks found: red for an error, which
 *     also reddens the border, amber for a warning;
 *   - nothing of either in a preview, and nothing on the trigger placeholder;
 *   - the step's name on up to two lines, never cut to one.
 *
 * jsdom's CSS parser drops var() and color-mix() values, so the colour checks
 * read the raw style objects through react-test-renderer.
 */

import WorkflowNode, {
  WORKFLOW_NODE_SETUP_TEXT,
  WORKFLOW_NODE_TITLE_MAX_LINES,
} from "../../../../UI/Components/Workflow/Component";
import {
  WorkflowCanvasActions,
  WorkflowCanvasActionsContext,
} from "../../../../UI/Components/Workflow/WorkflowCanvasActions";
import { WorkflowViewOnlyContext } from "../../../../UI/Components/Workflow/WorkflowViewOnly";
import {
  WorkflowLintTone,
  WorkflowNodeIssueSummary,
  WorkflowNodeRenderData,
} from "../../../../UI/Components/Workflow/GraphLintSummary";
import ComponentMetadata, {
  ComponentInputType,
  ComponentType,
  NodeType,
} from "../../../../Types/Workflow/Component";
import IconProp from "../../../../Types/Icon/IconProp";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import renderer, {
  ReactTestInstance,
  ReactTestRenderer,
} from "react-test-renderer";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

// React Flow's Handle needs the canvas's store; the card is tested on its own.
jest.mock("reactflow", () => {
  return {
    __esModule: true,
    Handle: (): null => {
      return null;
    },
    Position: {
      Top: "top",
      Bottom: "bottom",
      Left: "left",
      Right: "right",
    },
    useNodeId: (): string => {
      return "canvas-node";
    },
    useUpdateNodeInternals: (): ((nodeId: string) => void) => {
      return (): void => {};
    },
  };
});

// Records what each tooltip would say, without Tippy's hover machinery.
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

const METADATA: ComponentMetadata = {
  id: "slack-send-message-to-channel",
  title: "Send Message to Slack",
  description: "Send message to slack channel",
  category: "Slack",
  iconProp: IconProp.Slack,
  componentType: ComponentType.Component,
  arguments: [
    {
      id: "webhook-url",
      name: "Slack Incoming Webhook URL",
      description: "Where to send it.",
      required: true,
      type: ComponentInputType.URL,
    },
    {
      id: "text",
      name: "Message Text",
      description: "What to send.",
      required: true,
      type: ComponentInputType.Markdown,
    },
  ],
  returnValues: [],
  inPorts: [{ id: "in", title: "In", description: "Start." }],
  outPorts: [
    { id: "success", title: "Success", description: "Sent." },
    { id: "error", title: "Error", description: "Not sent." },
  ],
};

const MISSING: Array<string> = [
  '"Slack Incoming Webhook URL" is required but empty.',
  '"Message Text" is required but empty.',
];
const UNCONNECTED: string =
  "Nothing connects to this step from the trigger, so it will never run.";
const BAD_JSON: string = '"Headers" is not valid JSON. Unexpected token.';

// What an error does to the card's border.
const RED_BORDER: string = "#fca5a5";

type SummaryFunction = (
  params: Partial<WorkflowNodeIssueSummary>,
) => WorkflowNodeIssueSummary;

const summary: SummaryFunction = (
  params: Partial<WorkflowNodeIssueSummary>,
): WorkflowNodeIssueSummary => {
  return {
    missingSettingMessages: params.missingSettingMessages || [],
    errorMessages: params.errorMessages || [],
    warningMessages: params.warningMessages || [],
  };
};

type MakeDataFunction = (
  overrides?: Partial<WorkflowNodeRenderData>,
) => WorkflowNodeRenderData;

const makeData: MakeDataFunction = (
  overrides: Partial<WorkflowNodeRenderData> = {},
): WorkflowNodeRenderData => {
  return {
    id: "slack-send-message-to-channel-1",
    internalId: "runner-1",
    nodeType: NodeType.Node,
    componentType: ComponentType.Component,
    metadataId: METADATA.id,
    metadata: METADATA,
    error: "",
    arguments: {},
    returnValues: {},
    ...overrides,
  };
};

type RenderCardFunction = (
  data: WorkflowNodeRenderData,
  selected?: boolean,
) => void;

const renderCard: RenderCardFunction = (
  data: WorkflowNodeRenderData,
  selected: boolean = false,
): void => {
  render(<WorkflowNode data={data} selected={selected} />);
};

type TooltipTextOfFunction = (element: HTMLElement) => string | null;

const tooltipTextOf: TooltipTextOfFunction = (
  element: HTMLElement,
): string | null => {
  return (
    element
      .closest('[data-testid="tooltip"]')
      ?.getAttribute("data-tooltip-text") ?? null
  );
};

type GetCardFunction = () => HTMLElement;

// The card is the outermost element the component draws.
const getCard: GetCardFunction = (): HTMLElement => {
  return screen
    .getByText(METADATA.title)
    .closest('[class="cursor-pointer"]') as HTMLElement;
};

afterEach(() => {
  cleanup();
});

describe("Workflow step card: a step that still needs setting up", () => {
  test("says Click to set up, and which settings are empty on hover", () => {
    renderCard(
      makeData({
        issueSummary: summary({ missingSettingMessages: MISSING }),
      }),
    );

    const prompt: HTMLElement = screen.getByTestId("workflow-node-setup-hint");
    expect(prompt).toHaveTextContent(WORKFLOW_NODE_SETUP_TEXT);
    expect(WORKFLOW_NODE_SETUP_TEXT).toBe("Click to set up");
    expect(tooltipTextOf(prompt)).toBe(MISSING.join("\n"));
  });

  test("an empty required setting alone draws no badge and no red border", () => {
    renderCard(
      makeData({
        issueSummary: summary({ missingSettingMessages: MISSING }),
        // The plain text still names it, as it always has; the summary wins.
        error: MISSING.join("\n"),
      }),
    );

    expect(
      screen.queryByTestId("workflow-node-issue-badge"),
    ).not.toBeInTheDocument();
    expect(getCard().style.borderColor).not.toBe(RED_BORDER);
  });

  test("a step that is also not connected gets an amber badge for that, beside the prompt", () => {
    renderCard(
      makeData({
        issueSummary: summary({
          missingSettingMessages: MISSING,
          warningMessages: [UNCONNECTED],
        }),
      }),
    );

    const badge: HTMLElement = screen.getByTestId("workflow-node-issue-badge");
    expect(badge).toHaveAttribute("data-tone", WorkflowLintTone.Warning);
    expect(tooltipTextOf(badge)).toBe(UNCONNECTED);
    expect(screen.getByTestId("workflow-node-setup-hint")).toBeInTheDocument();
    expect(getCard().style.borderColor).not.toBe(RED_BORDER);
  });

  test("the prompt sits under the step's description, inside the card", () => {
    renderCard(
      makeData({
        issueSummary: summary({ missingSettingMessages: MISSING }),
      }),
    );

    const description: HTMLElement = screen.getByText(METADATA.description);
    const prompt: HTMLElement = screen.getByTestId("workflow-node-setup-hint");

    expect(getCard()).toContainElement(prompt);
    expect(
      description.compareDocumentPosition(prompt) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });
});

describe("Workflow step card: problems the checks found", () => {
  test("an error draws a red badge and a red border", () => {
    renderCard(
      makeData({
        issueSummary: summary({ errorMessages: [BAD_JSON] }),
      }),
    );

    const badge: HTMLElement = screen.getByTestId("workflow-node-issue-badge");
    expect(badge).toHaveAttribute("data-tone", WorkflowLintTone.Error);
    expect(tooltipTextOf(badge)).toBe(BAD_JSON);
    expect(getCard().style.borderColor).toBe(RED_BORDER);
    expect(
      screen.queryByTestId("workflow-node-setup-hint"),
    ).not.toBeInTheDocument();
  });

  test("an error outranks a warning, and the badge reads the error first", () => {
    renderCard(
      makeData({
        issueSummary: summary({
          errorMessages: [BAD_JSON],
          warningMessages: [UNCONNECTED],
        }),
      }),
    );

    const badge: HTMLElement = screen.getByTestId("workflow-node-issue-badge");
    expect(badge).toHaveAttribute("data-tone", WorkflowLintTone.Error);
    expect(tooltipTextOf(badge)).toBe(`${BAD_JSON}\n${UNCONNECTED}`);
  });

  test("a warning alone leaves the border to the step's own colours", () => {
    renderCard(
      makeData({
        issueSummary: summary({ warningMessages: [UNCONNECTED] }),
      }),
      true,
    );

    expect(screen.getByTestId("workflow-node-issue-badge")).toHaveAttribute(
      "data-tone",
      WorkflowLintTone.Warning,
    );
    // Slack's notification green, as for any selected Slack step.
    expect(getCard().style.borderColor).toBe("#10b981");
  });

  test("a step can need setting up and have an error at once, and says both", () => {
    renderCard(
      makeData({
        issueSummary: summary({
          missingSettingMessages: [MISSING[1] as string],
          errorMessages: [BAD_JSON],
        }),
      }),
    );

    expect(screen.getByTestId("workflow-node-setup-hint")).toBeInTheDocument();
    expect(screen.getByTestId("workflow-node-issue-badge")).toHaveAttribute(
      "data-tone",
      WorkflowLintTone.Error,
    );
    expect(tooltipTextOf(screen.getByTestId("workflow-node-issue-badge"))).toBe(
      BAD_JSON,
    );
  });

  test("plain error text with no summary still shows as an error", () => {
    renderCard(makeData({ error: "Something is wrong with this step." }));

    const badge: HTMLElement = screen.getByTestId("workflow-node-issue-badge");
    expect(badge).toHaveAttribute("data-tone", WorkflowLintTone.Error);
    expect(tooltipTextOf(badge)).toBe("Something is wrong with this step.");
  });

  test("a step the checks are happy with shows neither", () => {
    renderCard(makeData({ arguments: { "webhook-url": "x", text: "y" } }));

    expect(
      screen.queryByTestId("workflow-node-issue-badge"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("workflow-node-setup-hint"),
    ).not.toBeInTheDocument();
  });
});

describe("Workflow step card: where nothing is said", () => {
  test("a preview shows no prompt and no badge", () => {
    renderCard(
      makeData({
        isPreview: true,
        issueSummary: summary({
          missingSettingMessages: MISSING,
          errorMessages: [BAD_JSON],
        }),
      }),
    );

    expect(
      screen.queryByTestId("workflow-node-setup-hint"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("workflow-node-issue-badge"),
    ).not.toBeInTheDocument();
  });

  test("the trigger placeholder is an empty slot, not a step to set up", () => {
    renderCard(
      makeData({
        nodeType: NodeType.PlaceholderNode,
        componentType: ComponentType.Trigger,
        metadata: {
          ...METADATA,
          title: "Trigger",
          description: "Choose what starts this workflow",
          componentType: ComponentType.Trigger,
        },
        issueSummary: summary({ missingSettingMessages: MISSING }),
      }),
    );

    expect(
      screen.getByText("Choose what starts this workflow"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("workflow-node-setup-hint"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("workflow-node-issue-badge"),
    ).not.toBeInTheDocument();
  });

  /*
   * react-flow draws each step in a focusable button that a click, Enter and
   * Space press through the canvas (Workflow.test). A card that heard clicks
   * of its own was a second, mouse-only way in (#9223).
   */
  test("the card hears no click or key of its own: the step's button around it does", () => {
    const outside: MockFunction = getJestMockFunction();
    const { container } = render(
      <div onClick={outside as unknown as () => void}>
        <WorkflowNode
          data={makeData({
            issueSummary: summary({ missingSettingMessages: MISSING }),
          })}
          selected={false}
        />
      </div>,
    );

    fireEvent.click(screen.getByTestId("workflow-node-setup-hint"));

    // The click goes on to the step's button, untouched.
    expect(outside).toHaveBeenCalledTimes(1);
    for (const element of Array.from(container.querySelectorAll("*"))) {
      expect(element.getAttribute("tabindex")).toBeNull();
      expect(element.getAttribute("role")).not.toBe("button");
    }
  });
});

describe("Workflow step card: colours that hold in dark mode", () => {
  type FindByTestIdFunction = (
    tree: ReactTestRenderer,
    testId: string,
  ) => ReactTestInstance;

  const findByTestId: FindByTestIdFunction = (
    tree: ReactTestRenderer,
    testId: string,
  ): ReactTestInstance => {
    return tree.root.find((instance: ReactTestInstance) => {
      return (
        typeof instance.type === "string" &&
        instance.props["data-testid"] === testId
      );
    });
  };

  test("the prompt draws on the theme's surface and text colours", () => {
    let tree: ReactTestRenderer | null = null;
    renderer.act(() => {
      tree = renderer.create(
        <WorkflowNode
          data={makeData({
            issueSummary: summary({ missingSettingMessages: MISSING }),
          })}
          selected={false}
        />,
      );
    });

    const style: React.CSSProperties = findByTestId(
      tree as unknown as ReactTestRenderer,
      "workflow-node-setup-hint",
    ).props["style"] as React.CSSProperties;

    expect(String(style.backgroundColor)).toContain("var(--ou-surface-primary");
    expect(String(style.color)).toContain("var(--ou-text-secondary");
    expect(String(style.border)).toContain("dashed");
  });

  test("both badges mix their tint into the theme's surface", () => {
    for (const issueSummary of [
      summary({ errorMessages: [BAD_JSON] }),
      summary({ warningMessages: [UNCONNECTED] }),
    ]) {
      let tree: ReactTestRenderer | null = null;
      renderer.act(() => {
        tree = renderer.create(
          <WorkflowNode
            data={makeData({ issueSummary: issueSummary })}
            selected={false}
          />,
        );
      });

      const style: React.CSSProperties = findByTestId(
        tree as unknown as ReactTestRenderer,
        "workflow-node-issue-badge",
      ).props["style"] as React.CSSProperties;

      expect(String(style.backgroundColor)).toContain(
        "var(--ou-surface-primary",
      );
    }
  });
});

/*
 * A step's name is what the canvas is read by. Cut to one line, "On Create
 * or Update Incident" and "On Create or Update Incident Episode" both read
 * "On Create or Update Incid…", and so did most steps of a model with a long
 * name. It takes up to two lines now; longer still, it ends in "…" and is
 * said whole on hover. The real browser checks the drawing
 * (E2E/WorkflowBuilder/WorkflowBuilderCreateOrUpdate.spec.ts).
 */
describe("Workflow step card: its name", () => {
  const LONG_TITLE: string = "On Create or Update Incident Episode";

  type TitleStyleFunction = (data: WorkflowNodeRenderData) => {
    title: ReactTestInstance;
    header: ReactTestInstance;
  };

  const drawTitle: TitleStyleFunction = (
    data: WorkflowNodeRenderData,
  ): { title: ReactTestInstance; header: ReactTestInstance } => {
    let tree: ReactTestRenderer | null = null;
    renderer.act(() => {
      tree = renderer.create(<WorkflowNode data={data} selected={false} />);
    });

    const title: ReactTestInstance = (
      tree as unknown as ReactTestRenderer
    ).root.find((instance: ReactTestInstance) => {
      return (
        typeof instance.type === "string" &&
        instance.props["data-testid"] === "workflow-node-title"
      );
    });

    return { title: title, header: title.parent as ReactTestInstance };
  };

  const longStep: () => WorkflowNodeRenderData = (): WorkflowNodeRenderData => {
    return makeData({
      metadata: {
        ...METADATA,
        title: LONG_TITLE,
        componentType: ComponentType.Trigger,
      },
      componentType: ComponentType.Trigger,
    });
  };

  test("wraps onto a second line instead of being cut on the first", () => {
    const style: React.CSSProperties = drawTitle(longStep()).title.props[
      "style"
    ] as React.CSSProperties;

    expect(WORKFLOW_NODE_TITLE_MAX_LINES).toBe(2);
    expect(style.whiteSpace).toBeUndefined();
    expect(style.textOverflow).toBeUndefined();
    expect(style.display).toBe("-webkit-box");
    expect(style.WebkitBoxOrient).toBe("vertical");
    expect(style.WebkitLineClamp).toBe(WORKFLOW_NODE_TITLE_MAX_LINES);
    expect(style.overflow).toBe("hidden");
  });

  test("is said whole, on hover too", () => {
    renderCard(longStep());

    const title: HTMLElement = screen.getByTestId("workflow-node-title");

    expect(title).toHaveTextContent(LONG_TITLE);
    expect(title).toHaveAttribute("title", LONG_TITLE);
  });

  test("stops short of the problem badge in the corner, and has the width back without one", () => {
    const withBadge: React.CSSProperties = drawTitle(
      makeData({ issueSummary: summary({ errorMessages: [BAD_JSON] }) }),
    ).header.props["style"] as React.CSSProperties;

    // Room on the right for the 22px badge set 8px in from the edge.
    expect(withBadge.padding).toBe("0.625rem 1.875rem 0.625rem 0.875rem");

    const withoutBadge: React.CSSProperties = drawTitle(
      makeData({ arguments: { "webhook-url": "x", text: "y" } }),
    ).header.props["style"] as React.CSSProperties;

    expect(withoutBadge.padding).toBe("0.625rem 0.875rem");
  });

  test("a preview, which never has the badge, keeps the whole width", () => {
    const style: React.CSSProperties = drawTitle(
      makeData({
        isPreview: true,
        issueSummary: summary({ errorMessages: [BAD_JSON] }),
      }),
    ).header.props["style"] as React.CSSProperties;

    expect(style.padding).toBe("0.625rem 0.875rem");
  });
});

describe("Workflow step card: the colour of a chat step", () => {
  type SelectedCardBorderFunction = (category: string, title: string) => string;

  const selectedCardBorder: SelectedCardBorderFunction = (
    category: string,
    title: string,
  ): string => {
    renderCard(
      makeData({ metadata: { ...METADATA, title: title, category: category } }),
      true,
    );

    return (
      screen.getByText(title).closest('[class="cursor-pointer"]') as HTMLElement
    ).style.borderColor;
  };

  test("an IRC step has the green of the other chat steps", () => {
    expect(selectedCardBorder("IRC", "Send Message to IRC")).toBe("#10b981");
  });

  test("a Mattermost step has the green of the other chat steps", () => {
    expect(selectedCardBorder("Mattermost", "Send Message to Mattermost")).toBe(
      "#10b981",
    );
  });

  test("a category with 'irc' inside a word is not taken for IRC", () => {
    expect(selectedCardBorder("Circuit", "Create One Circuit")).not.toBe(
      "#10b981",
    );
  });
});

describe("Workflow step card: floating hover/selection quick-action bar", () => {
  const makeActions: (
    overrides?: Partial<WorkflowCanvasActions>,
  ) => WorkflowCanvasActions = (
    overrides: Partial<WorkflowCanvasActions> = {},
  ): WorkflowCanvasActions => {
    return {
      onConfigureNode: getJestMockFunction(),
      onDuplicateNode: getJestMockFunction(),
      onDeleteNode: getJestMockFunction(),
      onRunStep: getJestMockFunction(),
      ...overrides,
    };
  };

  test("shows Configure, Duplicate, Run step, and Delete on a selected action card and stops propagation", () => {
    const actions: WorkflowCanvasActions = makeActions();
    const parentClick: MockFunction = getJestMockFunction();
    const data: WorkflowNodeRenderData = makeData();

    render(
      <div onClick={parentClick}>
        <WorkflowCanvasActionsContext.Provider value={actions}>
          <WorkflowNode data={data} selected={true} />
        </WorkflowCanvasActionsContext.Provider>
      </div>,
    );

    expect(
      screen.getByTestId("workflow-node-quick-actions"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("workflow-node-action-configure"));
    expect(actions.onConfigureNode).toHaveBeenCalledWith(data);

    fireEvent.click(screen.getByTestId("workflow-node-action-duplicate"));
    expect(actions.onDuplicateNode).toHaveBeenCalledWith(data.id);

    fireEvent.click(screen.getByTestId("workflow-node-action-run-step"));
    expect(actions.onRunStep).toHaveBeenCalledWith(data);

    fireEvent.click(screen.getByTestId("workflow-node-action-delete"));
    expect(actions.onDeleteNode).toHaveBeenCalledWith(data.id);

    expect(parentClick).not.toHaveBeenCalled();
  });

  test("appears on mouse enter and hides on mouse leave when not selected", () => {
    const actions: WorkflowCanvasActions = makeActions();

    render(
      <WorkflowCanvasActionsContext.Provider value={actions}>
        <WorkflowNode data={makeData()} selected={false} />
      </WorkflowCanvasActionsContext.Provider>,
    );

    expect(
      screen.queryByTestId("workflow-node-quick-actions"),
    ).not.toBeInTheDocument();

    fireEvent.mouseEnter(getCard());
    expect(
      screen.getByTestId("workflow-node-quick-actions"),
    ).toBeInTheDocument();

    fireEvent.mouseLeave(getCard());
    expect(
      screen.queryByTestId("workflow-node-quick-actions"),
    ).not.toBeInTheDocument();
  });

  test("hides Duplicate and Run step on Trigger nodes while keeping Configure and Delete", () => {
    const actions: WorkflowCanvasActions = makeActions();
    const triggerData: WorkflowNodeRenderData = makeData({
      id: "webhook-1",
      componentType: ComponentType.Trigger,
      metadata: {
        ...METADATA,
        id: "webhook",
        title: "Webhook",
        componentType: ComponentType.Trigger,
      },
    });

    render(
      <WorkflowCanvasActionsContext.Provider value={actions}>
        <WorkflowNode data={triggerData} selected={true} />
      </WorkflowCanvasActionsContext.Provider>,
    );

    expect(
      screen.getByTestId("workflow-node-action-configure"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("workflow-node-action-delete"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("workflow-node-action-duplicate"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("workflow-node-action-run-step"),
    ).not.toBeInTheDocument();
  });

  test("hides Run step when unsupported and disables it when runStepDisabledReason is provided", () => {
    const unsupportedActions: WorkflowCanvasActions = makeActions({
      onRunStep: undefined,
    });
    const { rerender } = render(
      <WorkflowCanvasActionsContext.Provider value={unsupportedActions}>
        <WorkflowNode data={makeData()} selected={true} />
      </WorkflowCanvasActionsContext.Provider>,
    );

    expect(
      screen.queryByTestId("workflow-node-action-run-step"),
    ).not.toBeInTheDocument();

    const lockedActions: WorkflowCanvasActions = makeActions({
      runStepDisabledReason: "No permission to run step",
    });

    rerender(
      <WorkflowCanvasActionsContext.Provider value={lockedActions}>
        <WorkflowNode data={makeData()} selected={true} />
      </WorkflowCanvasActionsContext.Provider>,
    );

    const runButton: HTMLElement = screen.getByTestId(
      "workflow-node-action-run-step",
    );
    expect(runButton).toBeDisabled();
    expect(tooltipTextOf(runButton)).toBe("No permission to run step");

    fireEvent.click(runButton);
    expect(lockedActions.onRunStep).not.toHaveBeenCalled();
  });

  test("never renders quick-action bar on trigger placeholders, preview cards, or view-only mode", () => {
    const actions: WorkflowCanvasActions = makeActions();

    const { rerender } = render(
      <WorkflowCanvasActionsContext.Provider value={actions}>
        <WorkflowNode
          data={makeData({ nodeType: NodeType.PlaceholderNode })}
          selected={true}
        />
      </WorkflowCanvasActionsContext.Provider>,
    );
    expect(
      screen.queryByTestId("workflow-node-quick-actions"),
    ).not.toBeInTheDocument();

    rerender(
      <WorkflowCanvasActionsContext.Provider value={actions}>
        <WorkflowNode data={makeData({ isPreview: true })} selected={true} />
      </WorkflowCanvasActionsContext.Provider>,
    );
    expect(
      screen.queryByTestId("workflow-node-quick-actions"),
    ).not.toBeInTheDocument();

    rerender(
      <WorkflowViewOnlyContext.Provider value={true}>
        <WorkflowCanvasActionsContext.Provider value={actions}>
          <WorkflowNode data={makeData()} selected={true} />
        </WorkflowCanvasActionsContext.Provider>
      </WorkflowViewOnlyContext.Provider>,
    );
    expect(
      screen.queryByTestId("workflow-node-quick-actions"),
    ).not.toBeInTheDocument();
  });
});

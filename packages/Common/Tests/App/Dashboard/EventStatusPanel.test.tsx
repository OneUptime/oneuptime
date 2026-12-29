import EventStatusPanel, {
  ComponentProps,
  EventPanelAction,
  EventStateAction,
  EventStateItem,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import {
  EVENT_HEADER_EDITABLE_FACT_CLASS_NAME,
  EVENT_HEADER_FACT_EDIT_HINT_CLASS_NAME,
  EVENT_HEADER_FACT_EDITOR_ATTRIBUTE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout";
import { EventStateKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateKinds";
import { getEventHeaderStateActions } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderStateActions";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { Black, Red500 } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import IconProp from "../../../Types/Icon/IconProp";
import { createTranslator } from "../../../Types/Translator";
import { StateListType } from "../../../Utils/StateOrder";

// React's warning for list items without a (unique) key.
const KEY_WARNING_PATTERN: RegExp = /unique "key"|same key/;
// A row gap on the facts' grid, at any width ("gap-y-4", "...:gap-y-2").
const GAP_Y_CLASS: RegExp = /(^|\s|:)gap-y-/;

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          if (key === "Resolve translation key") {
            return "Résoudre";
          }

          // A name a new project's incident states start with.
          if (key === "Identified") {
            return "Identificado";
          }

          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

/*
 * Incident, alert, and scheduled-maintenance detail pages all render their
 * state controls through EventStatusPanel. This suite deliberately exercises
 * that shared component through a real JSDOM render: the visual hierarchy is
 * only useful if the controls remain native buttons, the chevron joined to
 * the main one exposes the states that are not already visible, and both
 * layouts keep the same accessible action group.
 */

const CREATED_COLOR: Color = new Color("#64748b");
const ACKNOWLEDGED_COLOR: Color = new Color("#f59e0b");
const INVESTIGATING_COLOR: Color = new Color("#0ea5e9");
const RESOLVED_COLOR: Color = new Color("#10b981");

type MakeStateFunction = (
  id: string,
  name: string,
  color?: Color | undefined,
) => EventStateItem;

const makeState: MakeStateFunction = (
  id: string,
  name: string,
  color?: Color | undefined,
): EventStateItem => {
  return {
    id: id,
    name: name,
    color: color || CREATED_COLOR,
  };
};

type DefaultStatesFunction = () => Array<EventStateItem>;

const defaultStates: DefaultStatesFunction = (): Array<EventStateItem> => {
  return [
    makeState("created", "Created", CREATED_COLOR),
    makeState("acknowledged", "Acknowledged", ACKNOWLEDGED_COLOR),
    makeState("investigating", "Investigating", INVESTIGATING_COLOR),
    makeState("resolved", "Resolved", RESOLVED_COLOR),
  ];
};

type DefaultActionsFunction = () => Array<EventStateAction>;

const defaultActions: DefaultActionsFunction = (): Array<EventStateAction> => {
  return [
    {
      stateId: "acknowledged",
      label: "Acknowledge",
      icon: IconProp.Check,
      buttonStyle: ButtonStyleType.PRIMARY,
      id: "incident-acknowledge-btn",
    },
    {
      stateId: "resolved",
      label: "Resolve",
      icon: IconProp.CheckCircle,
      buttonStyle: ButtonStyleType.DANGER,
      id: "incident-resolve-btn",
    },
  ];
};

interface RenderedPanel {
  actionClicks: Array<string>;
  stateSelections: Array<string>;
}

type RenderPanelFunction = (
  overrides?: Partial<ComponentProps> | undefined,
) => RenderedPanel;

const renderPanel: RenderPanelFunction = (
  overrides?: Partial<ComponentProps> | undefined,
): RenderedPanel => {
  const actionClicks: Array<string> = [];
  const stateSelections: Array<string> = [];

  const props: ComponentProps = {
    stateList: StateListType.IncidentState,
    states: defaultStates(),
    identifier: "INC-42",
    currentStateId: "created",
    actions: defaultActions(),
    onActionClick: (stateId: string): void => {
      actionClicks.push(stateId);
    },
    onStateSelect: (stateId: string): void => {
      stateSelections.push(stateId);
    },
    ...overrides,
  };

  render(<EventStatusPanel {...props} />);

  return {
    actionClicks: actionClicks,
    stateSelections: stateSelections,
  };
};

type GetActionGroupFunction = () => HTMLElement;

const getActionGroup: GetActionGroupFunction = (): HTMLElement => {
  return screen.getByRole("group", { name: "Event actions" });
};

type GetStateMenuTriggerFunction = () => HTMLElement;

// The chevron joined to the main state button.
const getStateMenuTrigger: GetStateMenuTriggerFunction = (): HTMLElement => {
  return screen.getByRole("button", { name: "Change State" });
};

type ExpectNoStateMenuFunction = () => void;

const expectNoStateMenu: ExpectNoStateMenuFunction = (): void => {
  expect(
    screen.queryByRole("button", { name: "Change State" }),
  ).not.toBeInTheDocument();
  expect(
    screen.queryByTestId("event-header-split-button"),
  ).not.toBeInTheDocument();
};

type OpenMenuFunction = () => HTMLElement;

const openMenu: OpenMenuFunction = (): HTMLElement => {
  fireEvent.click(getStateMenuTrigger());
  return screen.getByRole("menu");
};

type GetMenuChoicesFunction = (menu: HTMLElement) => Array<HTMLElement>;

/*
 * MoreMenu historically wrapped a MoreMenuSection in one menuitem and put
 * the actual choices beneath it. Taking only leaf menuitems lets this test
 * describe the user-selectable states and remains valid if that redundant
 * wrapper is later removed.
 */
const getMenuChoices: GetMenuChoicesFunction = (
  menu: HTMLElement,
): Array<HTMLElement> => {
  return Array.from(
    menu.querySelectorAll<HTMLElement>('[role="menuitem"]'),
  ).filter((element: HTMLElement) => {
    return !element.querySelector('[role="menuitem"]');
  });
};

type GetMenuChoiceFunction = (menu: HTMLElement, name: string) => HTMLElement;

const getMenuChoice: GetMenuChoiceFunction = (
  menu: HTMLElement,
  name: string,
): HTMLElement => {
  const choice: HTMLElement | undefined = getMenuChoices(menu).find(
    (element: HTMLElement) => {
      return element.textContent?.trim() === name;
    },
  );

  if (!choice) {
    throw new Error(`Menu choice "${name}" was not rendered.`);
  }

  return choice;
};

type MenuChoiceNamesFunction = (menu: HTMLElement) => Array<string>;

const menuChoiceNames: MenuChoiceNamesFunction = (
  menu: HTMLElement,
): Array<string> => {
  return getMenuChoices(menu).map((element: HTMLElement) => {
    return element.textContent?.trim() || "";
  });
};

afterEach(() => {
  cleanup();
});

describe("EventStatusPanel action buttons", () => {
  test("renders actions as native buttons of one height in caller order", () => {
    renderPanel();

    const group: HTMLElement = getActionGroup();
    const acknowledge: HTMLElement = within(group).getByRole("button", {
      name: "Acknowledge",
    });
    const resolve: HTMLElement = within(group).getByRole("button", {
      name: "Resolve",
    });
    const otherStates: HTMLElement = within(group).getByRole("button", {
      name: "Change State",
    });

    expect(acknowledge.tagName).toBe("BUTTON");
    expect(resolve.tagName).toBe("BUTTON");
    expect(acknowledge).toHaveAttribute("type", "button");
    expect(resolve).toHaveAttribute("type", "button");
    expect(acknowledge).toHaveClass("min-h-9");
    expect(resolve).toHaveClass("min-h-9");

    const controls: Array<HTMLElement> = within(group).getAllByRole("button");
    // The main button's own chevron comes right after it.
    expect(controls).toEqual([acknowledge, otherStates, resolve]);
  });

  test("translates action labels and keeps the full label available when truncated", () => {
    renderPanel({
      actions: [
        {
          stateId: "resolved",
          label: "Resolve translation key",
          buttonStyle: ButtonStyleType.PRIMARY,
        },
      ],
    });

    const translatedAction: HTMLElement = screen.getByRole("button", {
      name: "Résoudre",
    });

    expect(translatedAction).toHaveAttribute("title", "Résoudre");
    expect(
      screen.queryByRole("button", { name: "Resolve translation key" }),
    ).not.toBeInTheDocument();
  });

  test("preserves stable DOM ids and reports the clicked state id", () => {
    const rendered: RenderedPanel = renderPanel();

    const acknowledge: HTMLElement = screen.getByRole("button", {
      name: "Acknowledge",
    });
    const resolve: HTMLElement = screen.getByRole("button", {
      name: "Resolve",
    });

    expect(acknowledge).toHaveAttribute("id", "incident-acknowledge-btn");
    expect(resolve).toHaveAttribute("id", "incident-resolve-btn");

    fireEvent.click(acknowledge);
    fireEvent.click(resolve);

    expect(rendered.actionClicks).toEqual(["acknowledged", "resolved"]);
  });

  test("uses a solid indigo hierarchy for the primary action", () => {
    renderPanel();

    const acknowledge: HTMLElement = screen.getByRole("button", {
      name: "Acknowledge",
    });

    expect(acknowledge).toHaveClass("bg-indigo-600", "text-white");
    expect(acknowledge).not.toHaveClass("bg-white", "text-gray-700");
    expect(acknowledge).not.toHaveAttribute("style");
    expect(acknowledge.className).not.toContain("var(--btn");
  });

  test.each([ButtonStyleType.OUTLINE, ButtonStyleType.DANGER])(
    "renders non-primary style %s as the same neutral outline hierarchy",
    (buttonStyle: ButtonStyleType) => {
      renderPanel({
        actions: [
          {
            stateId: "resolved",
            label: "Secondary action",
            buttonStyle: buttonStyle,
          },
        ],
      });

      const button: HTMLElement = screen.getByRole("button", {
        name: "Secondary action",
      });

      expect(button).toHaveClass(
        "min-h-9",
        "border-gray-300",
        "bg-white",
        "text-gray-700",
      );
      expect(button).not.toHaveClass(
        "bg-indigo-600",
        "bg-red-600",
        "bg-green-600",
      );
      expect(button).not.toHaveAttribute("style");
    },
  );

  test("renders the requested action icons and leaves iconless actions clean", () => {
    renderPanel({
      actions: [
        ...defaultActions(),
        {
          stateId: "investigating",
          label: "Escalate",
          buttonStyle: ButtonStyleType.OUTLINE,
        },
      ],
    });

    const acknowledge: HTMLElement = screen.getByRole("button", {
      name: "Acknowledge",
    });
    const resolve: HTMLElement = screen.getByRole("button", {
      name: "Resolve",
    });
    const escalate: HTMLElement = screen.getByRole("button", {
      name: "Escalate",
    });

    const acknowledgeIcon: SVGElement | null = acknowledge.querySelector("svg");
    const resolveIcon: SVGElement | null = resolve.querySelector("svg");

    expect(acknowledgeIcon).toHaveClass("h-4", "w-4");
    expect(resolveIcon).toHaveClass("h-4", "w-4");
    expect(acknowledgeIcon?.innerHTML).not.toEqual(resolveIcon?.innerHTML);
    expect(escalate.querySelector("svg")).toBeNull();
  });

  test("uses the same native presentation when an action has no color", () => {
    renderPanel({
      actions: [
        {
          stateId: "acknowledged",
          label: "Colorless primary",
          buttonStyle: ButtonStyleType.PRIMARY,
        },
        {
          stateId: "resolved",
          label: "Colorless secondary",
          buttonStyle: ButtonStyleType.OUTLINE,
        },
      ],
    });

    const primary: HTMLElement = screen.getByRole("button", {
      name: "Colorless primary",
    });
    const secondary: HTMLElement = screen.getByRole("button", {
      name: "Colorless secondary",
    });

    expect(primary.tagName).toBe("BUTTON");
    expect(primary).toHaveClass("min-h-9", "bg-indigo-600", "text-white");
    expect(secondary.tagName).toBe("BUTTON");
    expect(secondary).toHaveClass(
      "min-h-9",
      "border-gray-300",
      "bg-white",
      "text-gray-700",
    );
    expect(primary).not.toHaveAttribute("style");
    expect(secondary).not.toHaveAttribute("style");
  });
});

describe("EventStatusPanel other states, on the main button", () => {
  test("excludes the current and visible-action states, preserves order, and deduplicates alternatives", () => {
    renderPanel({
      states: [
        makeState("created", "Created"),
        makeState("acknowledged", "Acknowledged"),
        makeState("investigating", "Investigating"),
        makeState("investigating", "Duplicate investigating"),
        makeState("monitoring", "Monitoring"),
        makeState("resolved", "Resolved"),
      ],
      currentStateId: "created",
    });

    const menu: HTMLElement = openMenu();

    expect(menuChoiceNames(menu)).toEqual(["Investigating", "Monitoring"]);
    expect(within(menu).queryByText("Created")).not.toBeInTheDocument();
    expect(within(menu).queryByText("Acknowledged")).not.toBeInTheDocument();
    expect(within(menu).queryByText("Resolved")).not.toBeInTheDocument();
    expect(
      within(menu).queryByText("Duplicate investigating"),
    ).not.toBeInTheDocument();
  });

  test("reports the selected alternative state and closes the menu", () => {
    const rendered: RenderedPanel = renderPanel();
    const menu: HTMLElement = openMenu();

    fireEvent.click(getMenuChoice(menu, "Investigating"));

    expect(rendered.stateSelections).toEqual(["investigating"]);
    // Picking from the menu does not press the button it is joined to.
    expect(rendered.actionClicks).toEqual([]);
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  });

  test("says what the menu is for", () => {
    renderPanel();

    expect(within(openMenu()).getByText("CHANGE STATE TO")).toBeInTheDocument();
  });

  test("opens from a chevron joined to the main button, never from a ⋯ of its own", () => {
    renderPanel();

    const split: HTMLElement = screen.getByTestId("event-header-split-button");
    const chevron: HTMLElement = getStateMenuTrigger();

    expect(within(split).getAllByRole("button")).toEqual([
      screen.getByRole("button", { name: "Acknowledge" }),
      chevron,
    ]);
    expect(split).not.toContainElement(
      screen.getByRole("button", { name: "Resolve" }),
    );
    expect(chevron).toHaveAttribute("type", "button");
    expect(chevron).toHaveAttribute("title", "Change State");
    expect(chevron).toHaveAttribute("aria-haspopup", "menu");
    expect(chevron).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.queryByRole("button", { name: "More actions" }),
    ).not.toBeInTheDocument();

    fireEvent.click(chevron);

    expect(chevron).toHaveAttribute("aria-expanded", "true");
  });

  test("the chevron wears its button's colours, and meets it without a gap", () => {
    renderPanel();

    const acknowledge: HTMLElement = screen.getByRole("button", {
      name: "Acknowledge",
    });
    const chevron: HTMLElement = getStateMenuTrigger();

    expect(chevron).toHaveClass("bg-indigo-600", "text-white", "min-h-9");
    expect(chevron).toHaveClass("rounded-e-md", "-ms-px");
    expect(acknowledge).toHaveClass("rounded-e-none");
    cleanup();

    // Beside a quiet main button ("Mark as Reviewed"), a quiet chevron.
    renderPanel({
      actions: [
        {
          stateId: "acknowledged",
          label: "Acknowledge",
          buttonStyle: ButtonStyleType.OUTLINE,
        },
      ],
    });

    expect(getStateMenuTrigger()).toHaveClass("bg-white", "border-gray-300");
    expect(getStateMenuTrigger()).not.toHaveClass("bg-indigo-600");
  });

  test("a button without a chevron keeps its own corners", () => {
    renderPanel();

    expect(screen.getByRole("button", { name: "Resolve" })).not.toHaveClass(
      "rounded-e-none",
    );
  });

  test("has no menu without a selection callback", () => {
    renderPanel({ onStateSelect: undefined });

    expectNoStateMenu();
    expect(screen.getByRole("button", { name: "Acknowledge" })).toHaveClass(
      "rounded-md",
    );
    expect(screen.getByRole("button", { name: "Acknowledge" })).not.toHaveClass(
      "rounded-e-none",
    );
  });

  test("has no menu when every other state already has a visible action", () => {
    renderPanel({
      states: [
        makeState("created", "Created"),
        makeState("acknowledged", "Acknowledged"),
        makeState("resolved", "Resolved"),
      ],
    });

    expectNoStateMenu();
  });

  test("has no menu when the current state is the only state", () => {
    renderPanel({
      states: [makeState("created", "Created")],
      actions: [],
    });

    expectNoStateMenu();
  });

  test("does not offer backward transitions from an intermediate state", () => {
    renderPanel({
      currentStateId: "acknowledged",
      actions: [
        {
          stateId: "resolved",
          label: "Resolve",
          buttonStyle: ButtonStyleType.PRIMARY,
        },
      ],
    });

    const menu: HTMLElement = openMenu();

    expect(menuChoiceNames(menu)).toEqual(["Investigating"]);
    expect(within(menu).queryByText("Created")).not.toBeInTheDocument();
  });

  test("does not render invalid backward transitions after resolution", () => {
    renderPanel({ currentStateId: "resolved", actions: [] });

    expectNoStateMenu();
  });

  test("keeps recovery alternatives available when the current state is missing", () => {
    renderPanel({ currentStateId: "removed-state" });

    expect(menuChoiceNames(openMenu())).toEqual(["Created", "Investigating"]);
  });

  /*
   * The menu asks the rule every state timeline holds a move to
   * (Common/Utils/StateMove), by the places the states hold in the
   * project's list: an episode's header is offered exactly what an
   * incident's is, and a record in a state of the project's own after
   * Resolved is offered nothing back up the list.
   */
  type PlacedStatesFunction = () => Array<EventStateItem>;

  const placedStates: PlacedStatesFunction = (): Array<EventStateItem> => {
    return [
      { ...makeState("created", "Created"), order: 1 },
      { ...makeState("acknowledged", "Acknowledged"), order: 2 },
      { ...makeState("investigating", "Investigating"), order: 3 },
      { ...makeState("resolved", "Resolved", RESOLVED_COLOR), order: 4 },
      // States of the project's own after Resolved.
      { ...makeState("reviewed", "Reviewed"), order: 5 },
      { ...makeState("closed", "Closed"), order: 6 },
    ];
  };

  const actionTo: (stateId: string, label: string) => EventStateAction = (
    stateId: string,
    label: string,
  ): EventStateAction => {
    return {
      stateId: stateId,
      label: label,
      buttonStyle: ButtonStyleType.OUTLINE,
    };
  };

  test("offers a resolved record only the project's own states after Resolved", () => {
    renderPanel({
      stateList: StateListType.IncidentState,
      states: placedStates(),
      currentStateId: "resolved",
      actions: [actionTo("reviewed", "Mark as Reviewed")],
    });

    expect(menuChoiceNames(openMenu())).toEqual(["Closed"]);
  });

  test("shows no menu for a record in the last state it can reach", () => {
    renderPanel({
      stateList: StateListType.AlertState,
      states: placedStates(),
      currentStateId: "closed",
      actions: [],
    });

    expectNoStateMenu();
  });

  test("goes by the states' places, not by the order they are handed in", () => {
    const [created, acknowledged, investigating, resolved, reviewed, closed] =
      placedStates() as [
        EventStateItem,
        EventStateItem,
        EventStateItem,
        EventStateItem,
        EventStateItem,
        EventStateItem,
      ];

    renderPanel({
      stateList: StateListType.IncidentState,
      states: [
        resolved,
        created,
        closed,
        reviewed,
        investigating,
        acknowledged,
      ],
      currentStateId: "acknowledged",
      actions: [actionTo("resolved", "Resolve")],
    });

    expect(menuChoiceNames(openMenu())).toEqual([
      "Closed",
      "Reviewed",
      "Investigating",
    ]);
  });

  test("offers a scheduled maintenance event only the states after the one it is in", () => {
    renderPanel({
      stateList: StateListType.ScheduledMaintenanceState,
      states: [
        { ...makeState("scheduled", "Scheduled"), order: 1 },
        { ...makeState("ongoing", "Ongoing"), order: 2 },
        { ...makeState("ended", "Ended"), order: 3 },
        { ...makeState("completed", "Completed"), order: 4 },
      ],
      currentStateId: "ongoing",
      actions: [actionTo("ended", "Mark as Ended")],
    });

    expect(menuChoiceNames(openMenu())).toEqual(["Completed"]);
  });

  /*
   * With the buttons the five headers hand in (getEventHeaderStateActions):
   * every state the record may move into is on a button or in the menu.
   */
  test.each([
    ["created", ["Acknowledge", "Change State", "Resolve"], "Investigating"],
    ["acknowledged", ["Mark as Investigating", "Resolve"], null],
    ["investigating", ["Resolve"], null],
  ] as Array<[string, Array<string>, string | null]>)(
    "an incident in %s shows %j",
    (stateId: string, names: Array<string>, inMenu: string | null) => {
      const flags: Record<string, Record<string, boolean>> = {
        created: { isCreatedState: true },
        acknowledged: { isAcknowledgedState: true },
        resolved: { isResolvedState: true },
      };
      const states: Array<EventStateItem> = placedStates().slice(0, 4);

      renderPanel({
        states: states,
        currentStateId: stateId,
        actions: getEventHeaderStateActions({
          kind: EventStateKind.Incident,
          states: states.map((state: EventStateItem) => {
            return {
              _id: state.id,
              name: state.name,
              order: state.order,
              ...flags[state.id],
            };
          }),
          currentStateId: stateId,
          translator: createTranslator(undefined, "en"),
          labels: null,
        }),
      });

      expect(
        within(getActionGroup())
          .getAllByRole("button")
          .map((button: HTMLElement): string => {
            return button.getAttribute("title") || "";
          }),
      ).toEqual(names);

      if (inMenu) {
        expect(menuChoiceNames(openMenu())).toEqual([inMenu]);
      }
    },
  );
});

describe("EventStatusPanel disabled behavior", () => {
  test("disables every visible action and suppresses action callbacks", () => {
    const rendered: RenderedPanel = renderPanel({ isDisabled: true });
    const acknowledge: HTMLElement = screen.getByRole("button", {
      name: "Acknowledge",
    });
    const resolve: HTMLElement = screen.getByRole("button", {
      name: "Resolve",
    });

    expect(acknowledge).toBeDisabled();
    expect(resolve).toBeDisabled();

    fireEvent.click(acknowledge);
    fireEvent.click(resolve);

    expect(rendered.actionClicks).toEqual([]);
  });

  test("makes the chevron accessibly disabled and prevents mouse or keyboard opening", () => {
    const rendered: RenderedPanel = renderPanel({ isDisabled: true });
    const trigger: HTMLElement = getStateMenuTrigger();

    expect(trigger.tagName).toBe("BUTTON");
    expect(trigger).toBeDisabled();

    fireEvent.click(trigger);
    fireEvent.keyDown(trigger, { key: "Enter", code: "Enter" });
    fireEvent.keyDown(trigger, { key: " ", code: "Space" });

    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(rendered.stateSelections).toEqual([]);
  });
});

describe("EventStatusPanel action-group layout", () => {
  test("labels one group for every action, the buttons in a wrapping place of their own", () => {
    renderPanel();

    const group: HTMLElement = getActionGroup();
    const buttons: HTMLElement = screen.getByTestId("event-header-buttons");

    expect(group).toHaveAttribute("aria-label", "Event actions");
    expect(group).toHaveAttribute("data-testid", "event-header-actions");
    expect(Array.from(group.children)).toEqual([buttons]);
    expect(buttons).toHaveClass(
      "flex",
      "min-w-0",
      "flex-auto",
      "flex-wrap",
      "justify-end",
    );
    expect(within(buttons).getAllByRole("button")).toEqual([
      screen.getByRole("button", { name: "Acknowledge" }),
      getStateMenuTrigger(),
      screen.getByRole("button", { name: "Resolve" }),
    ]);
  });

  test("keeps the chevron as tall as its button, and wide enough for a finger on a touch screen", () => {
    renderPanel();

    expect(getStateMenuTrigger()).toHaveClass(
      "min-h-9",
      "w-9",
      "shrink-0",
      "[@media(pointer:coarse)]:w-11",
    );
  });

  test("lays the main button and its chevron out as the one button they are", () => {
    renderPanel();

    // It grows on a phone and wraps with the others, never apart.
    expect(screen.getByTestId("event-header-split-button")).toHaveClass(
      "flex",
      "max-w-full",
      "flex-auto",
      "[@container(min-width:36rem)]:flex-none",
    );
  });

  test("gives a long state name a second line, and its button the whole of it", () => {
    renderPanel({
      actions: [
        {
          stateId: "acknowledged",
          label: "A very long custom scheduled maintenance state label",
          buttonStyle: ButtonStyleType.PRIMARY,
        },
      ],
    });

    const button: HTMLElement = screen.getByRole("button", {
      name: "A very long custom scheduled maintenance state label",
    });

    expect(button).toHaveClass(
      "min-w-[7rem]",
      "max-w-full",
      "flex-auto",
      "[@container(min-width:36rem)]:max-w-80",
      "[@container(min-width:36rem)]:flex-none",
    );
    expect(button).not.toHaveClass("sm:max-w-80");
    expect(button).toHaveAttribute(
      "title",
      "A very long custom scheduled maintenance state label",
    );

    const words: HTMLElement | null = button.querySelector("span");
    expect(words).toHaveClass("line-clamp-2", "whitespace-normal");
    expect(words).not.toHaveClass("truncate");
  });

  test("keeps every other action to one line: its words are OneUptime's own", () => {
    renderPanel({
      secondaryActions: [
        { id: "add-note", label: "Add Note", onClick: getJestMockFunction() },
      ],
    });

    expect(
      screen.getByRole("button", { name: "Add Note" }).querySelector("span"),
    ).toHaveClass("truncate");
  });

  test("draws the menu of states over the page, outside the header", () => {
    renderPanel({ title: "Database connection failures" });

    const menu: HTMLElement = openMenu();

    // The header is a size container: a menu inside it would sit under the cards after it.
    expect(screen.getByTestId("event-header")).not.toContainElement(menu);
  });
});

describe("EventStatusPanel header layout, by its own width", () => {
  type HeaderPartsFunction = () => {
    header: HTMLElement;
    top: HTMLElement;
    chips: HTMLElement;
    title: HTMLElement | null;
    actions: HTMLElement | null;
  };

  const headerParts: HeaderPartsFunction = () => {
    return {
      header: screen.getByTestId("event-header"),
      top: screen.getByTestId("event-header-top"),
      chips: screen.getByTestId("event-header-chips"),
      title: screen.queryByTestId("event-header-title"),
      actions: screen.queryByTestId("event-header-actions"),
    };
  };

  type BesideWidthFunction = () => number;

  // The width the header says it puts the actions beside the pills from.
  const besideWidth: BesideWidthFunction = (): number => {
    const value: string | null = screen
      .getByTestId("event-header")
      .getAttribute("data-actions-beside-from");

    return Number((value || "").replace("rem", ""));
  };

  test("is a size container, read in the order number and pills, title, actions", () => {
    renderPanel({ title: "Database connection failures" });

    const { header, top, chips, title, actions } = headerParts();

    expect(header.tagName).toBe("SECTION");
    expect(header).toHaveClass(
      "relative",
      "rounded-xl",
      "border",
      "border-gray-200",
      "bg-white",
      "shadow-sm",
      "[container-type:inline-size]",
    );
    expect(Array.from(top.children)).toEqual([chips, title, actions]);
    expect(title).toHaveTextContent("Database connection failures");
    expect(title?.tagName).toBe("H2");
    expect(chips).toContainElement(screen.getByTitle("Number"));
    expect(chips).toContainElement(screen.getByTestId("pill"));
  });

  test("draws the number as a security case draws its own: a grey monospace chip named Number", () => {
    renderPanel({ title: "Database connection failures" });

    const identifier: HTMLElement = screen.getByTestId("event-header-number");

    expect(identifier).toBe(screen.getByTitle("Number"));
    expect(identifier).toHaveTextContent("INC-42");
    expect(identifier).toHaveClass(
      "rounded-md",
      "bg-gray-100",
      "font-mono",
      "text-xs",
      "font-semibold",
      "text-gray-700",
    );
  });

  test("keeps the whole title on lines of its own: wrapped, never cut short", () => {
    renderPanel({
      title:
        "Payment webhook 5xx rate above 5% on the eu-west-1 checkout cluster for every region",
    });

    const title: HTMLElement = screen.getByRole("heading", { level: 2 });

    expect(title).toHaveClass(
      "basis-full",
      "break-words",
      "text-xl",
      "font-semibold",
      "[overflow-wrap:anywhere]",
    );
    expect(title).not.toHaveClass("truncate");
    expect(title).not.toHaveClass("line-clamp-1");
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
  });

  test("puts the actions beside the pills from the width the buttons need, and the title under both", () => {
    renderPanel({ title: "Database connection failures" });

    const { top, chips, title, actions } = headerParts();
    const width: number = besideWidth();
    const at: (classes: string) => Array<string> = (
      classes: string,
    ): Array<string> => {
      return classes.split(" ").map((className: string): string => {
        return `[@container(min-width:${width}rem)]:${className}`;
      });
    };

    expect(width).toBeGreaterThan(0);
    expect(top).toHaveClass(
      "flex",
      "flex-wrap",
      ...at("grid grid-cols-[minmax(0,1fr)_auto]"),
    );
    expect(chips).toHaveClass(...at("col-start-1 row-start-1 pe-0"));
    expect(title).toHaveClass(...at("col-span-2 row-start-2"));
    expect(actions).toHaveClass(
      "ms-auto",
      "w-full",
      "justify-end",
      ...at("col-start-2 row-start-1 w-auto"),
    );
  });

  test("needs a wider header for a third button, and wider still for longer words", () => {
    renderPanel({ title: "Checkout latency" });
    const twoButtons: number = besideWidth();
    cleanup();

    renderPanel({
      title: "Checkout latency",
      secondaryActions: [
        {
          id: "alert-declare-incident-btn",
          label: "Declare Incident",
          icon: IconProp.Alert,
          onClick: (): void => {},
        },
      ],
    });
    const threeButtons: number = besideWidth();
    cleanup();

    renderPanel({
      title: "Checkout latency",
      actions: [
        {
          stateId: "acknowledged",
          label: "Bestätigen und benachrichtigen",
          icon: IconProp.Check,
          buttonStyle: ButtonStyleType.PRIMARY,
        },
        {
          stateId: "resolved",
          label: "Als behoben markieren",
          icon: IconProp.CheckCircle,
          buttonStyle: ButtonStyleType.OUTLINE,
        },
      ],
    });
    const longerWords: number = besideWidth();

    expect(threeButtons).toBeGreaterThan(twoButtons);
    expect(longerWords).toBeGreaterThan(twoButtons);
  });

  test("needs a wider header for the chevron, which is part of its button", () => {
    renderPanel({ title: "Database connection failures" });
    const withChevron: number = besideWidth();
    cleanup();

    renderPanel({
      title: "Database connection failures",
      onStateSelect: undefined,
    });

    expect(withChevron).toBeGreaterThan(besideWidth());
  });

  test("lets the pills take the whole row: nothing sits in the header's corner", () => {
    renderPanel({ title: "Database connection failures" });

    expect(screen.queryByTestId("event-header-more-place")).toBeNull();
    expect(headerParts().chips).not.toHaveClass("pe-11");
  });

  test("draws no actions group, and switches nothing, when there is nothing to do", () => {
    renderPanel({
      title: "Database connection failures",
      currentStateId: "resolved",
      actions: [],
      onStateSelect: undefined,
    });

    const { header, top, actions } = headerParts();

    expect(actions).toBeNull();
    expect(
      screen.queryByRole("group", { name: "Event actions" }),
    ).not.toBeInTheDocument();
    expect(header).toHaveAttribute("data-actions-beside-from", "never");
    expect(top.className).not.toContain("@container");
  });

  test("keeps the buttons under the title at every width when even the widest header cannot hold them", () => {
    renderPanel({
      title: "Database connection failures",
      secondaryActions: Array.from(
        { length: 9 },
        (_value: unknown, index: number) => {
          return {
            id: `secondary-${index}`,
            label: `A long secondary action number ${index}`,
            icon: IconProp.Alert,
            onClick: (): void => {},
          };
        },
      ),
    });

    const { header, top, actions } = headerParts();

    expect(header).toHaveAttribute("data-actions-beside-from", "never");
    expect(top.className).not.toContain("@container");
    expect(actions).toHaveClass("ms-auto", "w-full", "justify-end");
  });

  test("lays nothing out by the window's breakpoints", () => {
    renderPanel({
      title: "Database connection failures",
      severity: { name: "Critical", color: Red500 },
      isPrivate: true,
      durationStartsAt: new Date("2026-08-07T10:00:00.000Z"),
      durationEndsAt: new Date("2026-08-07T10:05:00.000Z"),
      facts: [{ label: "Monitor", value: "checkout-api" }],
      headerNotice: <div>Notice</div>,
    });

    const windowBreakpoint: RegExp = /(^|\s)(md|lg|xl|2xl):/;
    const offenders: Array<string> = Array.from(
      screen.getByTestId("event-header").querySelectorAll("*"),
    )
      .map((element: Element): string => {
        return element.getAttribute("class") || "";
      })
      .filter((className: string): boolean => {
        return windowBreakpoint.test(className);
      });

    expect(offenders).toEqual([]);
  });

  test("names its sides by where a line starts and ends, so a right-to-left page mirrors it", () => {
    renderPanel({ title: "Database connection failures" });

    const physicalSide: RegExp = /(^|\s|:)-?(ml|mr|pl|pr|left|right)-/;
    const offenders: Array<string> = Array.from(
      screen.getByTestId("event-header-top").querySelectorAll("*"),
    )
      .concat([screen.getByTestId("event-header-top")])
      .map((element: Element): string => {
        return element.getAttribute("class") || "";
      })
      .filter((className: string): boolean => {
        return physicalSide.test(className);
      });

    expect(offenders).toEqual([]);
  });

  test("falls back to black when hydrated current-state color is absent", () => {
    renderPanel({
      states: [
        {
          id: "created",
          name: "Created",
          // Older API payloads can omit this despite the model-level type.
          color: undefined as unknown as Color,
        },
      ],
      actions: [],
    });

    // The pill is a tint of its colour; its dot is the colour itself.
    expect(screen.getByTestId("pill-dot")).toHaveStyle({
      backgroundColor: "#000000",
    });
  });

  test("without a title keeps its number, pills, actions, track and facts", () => {
    renderPanel({ facts: [{ label: "Monitor", value: "checkout-api" }] });

    expect(screen.queryByRole("heading", { level: 2 })).not.toBeInTheDocument();
    expect(screen.getByTitle("Number")).toHaveTextContent("INC-42");
    expect(screen.getByTestId("pill")).toHaveTextContent("Created");
    expect(getActionGroup()).toBeInTheDocument();
    expect(screen.getByTestId("event-state-track")).toBeInTheDocument();
    expect(screen.getByTestId("event-status-facts")).toHaveTextContent(
      "checkout-api",
    );
  });
});

describe("EventStatusPanel state track", () => {
  type StepsFunction = () => Array<HTMLElement>;

  const steps: StepsFunction = (): Array<HTMLElement> => {
    return Array.from(
      screen.getByTestId("event-state-track").querySelectorAll("li"),
    );
  };

  test("draws every state as one track under the title, the current one the step", () => {
    renderPanel({ title: "Checkout latency", currentStateId: "acknowledged" });

    const track: HTMLElement = screen.getByRole("list", {
      name: "State progress",
    });

    expect(track.tagName).toBe("OL");
    expect(
      steps().map((step: HTMLElement): [string, string | null] => {
        return [step.textContent || "", step.getAttribute("data-step")];
      }),
    ).toEqual([
      ["Created", "reached"],
      ["Acknowledged", "current"],
      ["Investigating", "upcoming"],
      ["Resolved", "upcoming"],
    ]);
    expect(steps()[1]).toHaveAttribute("aria-current", "step");
    expect(steps()[0]).not.toHaveAttribute("aria-current");
    // Under the title, inside the header's top section.
    const title: HTMLElement = screen.getByRole("heading", { level: 2 });
    expect(
      title.compareDocumentPosition(track) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("fills the segments up to the current state in its colour, and greys the rest", () => {
    renderPanel({ currentStateId: "acknowledged" });

    const segments: Array<HTMLElement> = screen.getAllByTestId(
      "event-state-track-segment",
    );

    expect(segments).toHaveLength(4);
    expect(segments[0]).toHaveStyle({ backgroundColor: "#f59e0b" });
    expect(segments[1]).toHaveStyle({ backgroundColor: "#f59e0b" });
    expect(segments[2]).toHaveClass("bg-gray-200");
    expect(segments[2]!.style.backgroundColor).toBe("");
    expect(segments[3]).toHaveClass("bg-gray-200");
    for (const segment of segments) {
      expect(segment).toHaveAttribute("aria-hidden", "true");
      // A 4px line, quieter than the header's main button.
      expect(segment).toHaveClass("h-1", "rounded-full");
      expect(segment).not.toHaveClass("h-1.5");
    }
  });

  test("gives every state an equal share of the width - the current one at least its name's - cutting another long name whole under the pointer", () => {
    renderPanel({
      states: [
        makeState("created", "Created"),
        makeState(
          "verification",
          "Waiting for the customer to verify the fix in production",
        ),
        makeState("resolved", "Resolved"),
      ],
    });

    const track: HTMLElement = screen.getByTestId("event-state-track");
    const longName: HTMLElement = screen.getByTitle(
      "Waiting for the customer to verify the fix in production",
    );

    // jsdom does not read min-content, so the style is read as written.
    expect(track.getAttribute("style")).toContain(
      "grid-template-columns: minmax(min-content, 1fr) minmax(0, 1fr) minmax(0, 1fr)",
    );
    expect(longName).toHaveClass("truncate");
    expect(longName).not.toHaveClass("max-w-[50cqw]");
  });

  test("marks nothing reached when the current state is not in the list", () => {
    renderPanel({ currentStateId: "removed-state" });

    expect(
      steps().map((step: HTMLElement): string | null => {
        return step.getAttribute("data-step");
      }),
    ).toEqual(["upcoming", "upcoming", "upcoming", "upcoming"]);
  });

  test("draws no track for a record with a single state, or none", () => {
    renderPanel({ states: [makeState("created", "Created")], actions: [] });

    expect(screen.queryByTestId("event-state-track")).toBeNull();
  });

  test("reads a default state's name in the reader's words, a project's own as written", () => {
    renderPanel({
      states: [
        makeState("identified", "Identified"),
        makeState("created", "Created"),
        // The project's own name, though the locale has a word for it (#7780).
        makeState("resolved", "Resolve translation key"),
      ],
      actions: [],
    });

    expect(
      steps().map((step: HTMLElement): string => {
        return step.textContent || "";
      }),
    ).toEqual(["Identificado", "Created", "Resolve translation key"]);
  });
});

describe("EventStatusPanel how long", () => {
  const STARTED_AT: Date = new Date("2026-08-07T10:00:00.000Z");
  const ENDED_AT: Date = new Date("2026-08-07T10:05:00.000Z");

  test("is the first fact, labelled by its prefix over the duration", () => {
    renderPanel({
      title: "Checkout latency",
      durationPrefix: "Ongoing for",
      durationStartsAt: STARTED_AT,
      durationEndsAt: ENDED_AT,
      facts: [{ label: "Monitor", value: "checkout-api" }],
    });

    const facts: HTMLElement = screen.getByTestId("event-status-facts");
    const first: Element = facts.children[0]!;

    expect(first.querySelector("dt")).toHaveTextContent("Ongoing for");
    expect(first.querySelector("dd")).toHaveTextContent("5 minutes");
    expect(first.querySelector("dd")).toContainElement(
      screen.getByTestId("event-header-duration"),
    );
    expect(first.querySelector("dt svg")).not.toBeNull();
    expect(facts.children[1]!.querySelector("dt")).toHaveTextContent("Monitor");
  });

  test("says Ongoing for when no prefix is given, and the caller's word when it is", () => {
    renderPanel({ durationStartsAt: STARTED_AT, durationEndsAt: ENDED_AT });
    expect(
      screen.getByTestId("event-status-facts").querySelector("dt"),
    ).toHaveTextContent("Ongoing for");
    cleanup();

    renderPanel({
      durationPrefix: "Lasted",
      durationStartsAt: STARTED_AT,
      durationEndsAt: ENDED_AT,
    });
    expect(
      screen.getByTestId("event-status-facts").querySelector("dt"),
    ).toHaveTextContent("Lasted");
  });

  test("looks its label up in the reader's language", () => {
    renderPanel({
      durationPrefix: "Resolve translation key",
      durationStartsAt: STARTED_AT,
      durationEndsAt: ENDED_AT,
    });

    expect(
      screen.getByTestId("event-status-facts").querySelector("dt"),
    ).toHaveTextContent("Résoudre");
  });

  test("is left out without a start, and so are the facts when it was the only one", () => {
    renderPanel({ durationPrefix: "Starts in" });

    expect(screen.queryByTestId("event-header-duration")).toBeNull();
    expect(screen.queryByTestId("event-status-facts")).toBeNull();
  });

  test("never sits among the pills", () => {
    renderPanel({
      severity: { name: "Critical", color: Red500 },
      durationStartsAt: STARTED_AT,
      durationEndsAt: ENDED_AT,
    });

    expect(screen.getByTestId("event-header-chips")).not.toContainElement(
      screen.getByTestId("event-header-duration"),
    );
  });
});

describe("EventStatusPanel header notice", () => {
  test("draws the notice as a band at the foot of the header", () => {
    render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        identifier="INC-42"
        states={[]}
        actions={[]}
        onActionClick={() => {}}
        facts={[{ label: "Monitor", value: "checkout-api" }]}
        headerNotice={
          <div data-testid="header-notice">AI is investigating</div>
        }
      />,
    );

    const notice: HTMLElement = screen.getByTestId("header-notice");
    const band: HTMLElement = screen.getByTestId("event-header-notice");
    const header: HTMLElement = screen.getByTestId("event-header");

    expect(notice).toHaveTextContent("AI is investigating");
    expect(notice.parentElement).toBe(band);
    expect(header.lastElementChild).toBe(band);
    expect(band).toHaveClass(
      "rounded-b-[11px]",
      "border-t",
      "px-4",
      "py-3.5",
      "sm:px-5",
    );
    // A band of the header, not a box inside it.
    expect(band).not.toHaveClass("rounded-lg", "shadow-sm", "border");
    expect(screen.getByText("Database latency")).toBeInTheDocument();
    expect(screen.getByText("INC-42")).toBeInTheDocument();
  });

  test.each([
    ["ai", ["border-indigo-100", "bg-indigo-50/60"]],
    ["warning", ["border-amber-200", "bg-amber-50/70"]],
    ["danger", ["border-red-100", "bg-red-50/60"]],
    ["neutral", ["border-gray-100"]],
  ])(
    "paints a %s band in its own tone",
    (tone: string, classes: Array<string>) => {
      render(
        <EventStatusPanel
          stateList={StateListType.IncidentState}
          title="Database latency"
          states={[]}
          actions={[]}
          onActionClick={() => {}}
          headerNotice={<div>Notice</div>}
          headerNoticeTone={tone as "ai" | "warning" | "danger" | "neutral"}
        />,
      );

      const band: HTMLElement = screen.getByTestId("event-header-notice");

      expect(band).toHaveAttribute("data-tone", tone);
      expect(band).toHaveClass(...classes);
    },
  );

  test("is a neutral band when no tone is given", () => {
    render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        states={[]}
        actions={[]}
        onActionClick={() => {}}
        headerNotice={<div>Notice</div>}
      />,
    );

    expect(screen.getByTestId("event-header-notice")).toHaveAttribute(
      "data-tone",
      "neutral",
    );
  });

  test("draws no band when there is no notice", () => {
    render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        states={[]}
        actions={[]}
        onActionClick={() => {}}
        headerNoticeTone="ai"
      />,
    );

    expect(screen.queryByTestId("event-header-notice")).toBeNull();
  });

  test("keeps existing metadata, state progress, and actions intact beside the notice", () => {
    const onActionClick: MockFunction = getJestMockFunction();
    render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        states={[
          { id: "created", name: "Created", color: CREATED_COLOR },
          {
            id: "acknowledged",
            name: "Acknowledged",
            color: ACKNOWLEDGED_COLOR,
          },
        ]}
        currentStateId="created"
        severity={{ name: "Critical", color: Red500 }}
        isPrivate={true}
        durationPrefix="Ongoing for"
        durationStartsAt={new Date("2026-08-07T10:00:00.000Z")}
        durationEndsAt={new Date("2026-08-07T10:05:00.000Z")}
        actions={[
          {
            stateId: "acknowledged",
            label: "Acknowledge",
            icon: IconProp.Check,
            buttonStyle: ButtonStyleType.PRIMARY,
          },
        ]}
        onActionClick={onActionClick}
        headerNoticeTone="ai"
        headerNotice={
          <div data-testid="header-notice">AI is investigating</div>
        }
      />,
    );

    expect(screen.getAllByText("Created").length).toBeGreaterThan(0);
    expect(screen.getByText("Acknowledged")).toBeInTheDocument();
    expect(screen.getByText("Critical")).toBeInTheDocument();
    expect(screen.getByText("Private")).toBeInTheDocument();
    expect(screen.getByText("Ongoing for")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Acknowledge" }));
    expect(onActionClick).toHaveBeenCalledWith("acknowledged");
  });

  test("draws the notice whether or not the header has a title", () => {
    render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        identifier="#7"
        states={[{ id: "created", name: "Created", color: Black }]}
        currentStateId="created"
        actions={[]}
        onActionClick={() => {}}
        headerNotice={
          <div data-testid="header-notice">AI is investigating</div>
        }
      />,
    );

    expect(screen.getByText("#7")).toBeInTheDocument();
    expect(screen.getByText("Created")).toBeInTheDocument();
    expect(screen.getByTestId("header-notice")).toBeInTheDocument();
  });
});

/*
 * A reader who may not change the record's state - an Alert Member on an
 * incident, a project viewer - sees the state buttons locked, each saying
 * which permission is missing, as a table locks a row action
 * (PermissionGate); and no menu of other states, all of which would be
 * refused. While the permissions are not read yet, neither is shown.
 */
describe("EventStatusPanel state change permissions", () => {
  const REASON: string =
    "You do not have permission to create this Incident State Timeline.";

  test("a reader who may change the state gets working buttons", () => {
    const rendered: RenderedPanel = renderPanel({
      stateChangeGate: { isAllowed: true },
    });

    fireEvent.click(screen.getByRole("button", { name: "Acknowledge" }));

    expect(rendered.actionClicks).toEqual(["acknowledged"]);
    expect(getStateMenuTrigger()).toBeEnabled();
    expect(
      document.querySelector('[data-testid$="-disabled-wrapper"]'),
    ).toBeNull();
  });

  test("a reader who may not sees each state button locked, saying why, and no menu of states", () => {
    const rendered: RenderedPanel = renderPanel({
      stateChangeGate: { isAllowed: false, disabledReason: REASON },
    });

    const acknowledge: HTMLElement = screen.getByRole("button", {
      name: "Acknowledge",
    });
    const resolve: HTMLElement = screen.getByRole("button", {
      name: "Resolve",
    });
    const acknowledgeWrapper: HTMLElement = screen.getByTestId(
      "incident-acknowledge-btn-disabled-wrapper",
    );

    expect(acknowledge).toBeDisabled();
    expect(acknowledge).toHaveAttribute("aria-disabled", "true");
    expect(resolve).toBeDisabled();
    expect(acknowledge).toHaveClass("pointer-events-none", "w-full");
    expect(acknowledge).not.toHaveAttribute("title");
    expect(acknowledgeWrapper).toHaveAttribute("tabindex", "0");
    expect(acknowledgeWrapper).toContainElement(acknowledge);
    expect(
      screen.getByTestId("incident-resolve-btn-disabled-wrapper"),
    ).toContainElement(resolve);
    expectNoStateMenu();

    fireEvent.click(acknowledgeWrapper);
    fireEvent.click(acknowledge);

    expect(rendered.actionClicks).toEqual([]);

    fireEvent.mouseEnter(acknowledgeWrapper);

    expect(screen.getByRole("tooltip")).toHaveTextContent(REASON);
  });

  test("keeps a locked primary action its look, so the reader still sees what comes next", () => {
    renderPanel({
      stateChangeGate: { isAllowed: false, disabledReason: REASON },
    });

    const acknowledge: HTMLElement = screen.getByRole("button", {
      name: "Acknowledge",
    });

    // Its own colours, faded as every locked button is, and no hover.
    expect(acknowledge).toHaveClass(
      "bg-indigo-600",
      "opacity-50",
      "cursor-not-allowed",
    );
    expect(acknowledge).not.toHaveClass("hover:bg-indigo-700");
  });

  test("looks the reason up in the reader's language", () => {
    renderPanel({
      stateChangeGate: {
        isAllowed: false,
        disabledReason: "Resolve translation key",
      },
    });

    fireEvent.focus(
      screen.getByTestId("incident-acknowledge-btn-disabled-wrapper"),
    );

    expect(screen.getByRole("tooltip")).toHaveTextContent("Résoudre");
  });

  test("while the permissions are not known, shows neither the state buttons nor the menu, but the other actions", () => {
    renderPanel({
      stateChangeGate: { isAllowed: false },
      secondaryActions: [
        {
          id: "join-video-call",
          label: "Join call",
          icon: IconProp.VideoCamera,
          onClick: (): void => {},
        },
      ],
    });

    expect(
      screen.queryByRole("button", { name: "Acknowledge" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Resolve" }),
    ).not.toBeInTheDocument();
    expectNoStateMenu();
    expect(screen.getByRole("button", { name: "Join call" })).toBeEnabled();
  });

  test("never locks the actions that change no state", () => {
    const onJoin: MockFunction = getJestMockFunction();

    renderPanel({
      stateChangeGate: { isAllowed: false, disabledReason: REASON },
      secondaryActions: [
        {
          id: "join-video-call",
          label: "Join call",
          icon: IconProp.VideoCamera,
          onClick: onJoin,
        },
      ],
    });

    const join: HTMLElement = screen.getByRole("button", { name: "Join call" });

    expect(join).toBeEnabled();
    expect(screen.queryByTestId("join-video-call-disabled-wrapper")).toBeNull();

    fireEvent.click(join);

    expect(onJoin).toHaveBeenCalledTimes(1);
  });

  test("leaves the header as it was when no gate is given", () => {
    const rendered: RenderedPanel = renderPanel();

    fireEvent.click(screen.getByRole("button", { name: "Resolve" }));

    expect(rendered.actionClicks).toEqual(["resolved"]);
    expect(getStateMenuTrigger()).toBeInTheDocument();
  });
});

describe("EventStatusPanel header facts", () => {
  type GetFactsFunction = () => HTMLElement | null;

  const getFacts: GetFactsFunction = (): HTMLElement | null => {
    return screen.queryByTestId("event-status-facts");
  };

  type FactPairsFunction = (facts: HTMLElement) => Array<[string, string]>;

  const factPairs: FactPairsFunction = (
    facts: HTMLElement,
  ): Array<[string, string]> => {
    return Array.from(facts.children).map(
      (group: Element): [string, string] => {
        return [
          group.querySelector("dt")?.textContent?.trim() || "",
          group.querySelector("dd")?.textContent?.trim() || "",
        ];
      },
    );
  };

  test("renders facts as a description list of label and value pairs", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [
        { label: "Declared", value: "Sep 14, 18:01" },
        { label: "Declared by", value: "Probe US East" },
        { label: "Monitor", value: "checkout-api" },
      ],
    });

    const facts: HTMLElement = getFacts() as HTMLElement;

    expect(facts.tagName).toBe("DL");
    expect(factPairs(facts)).toEqual([
      ["Declared", "Sep 14, 18:01"],
      ["Declared by", "Probe US East"],
      ["Monitor", "checkout-api"],
    ]);

    for (const group of Array.from(facts.children)) {
      expect(group.tagName).toBe("DIV");
      expect(group.children[0]?.tagName).toBe("DT");
      expect(group.children[1]?.tagName).toBe("DD");
    }
  });

  test("keeps long values from overflowing their column", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [
        {
          label: "Monitor",
          value:
            "checkout-api-production-eu-west-1-primary-cluster-with-a-very-long-name",
        },
      ],
    });

    const facts: HTMLElement = getFacts() as HTMLElement;
    const value: HTMLElement = facts.querySelector("dd") as HTMLElement;

    expect(facts).toHaveClass("grid", "grid-cols-1");
    expect(value).toHaveClass("min-w-0", "break-words");
    expect(value).not.toHaveClass("truncate");
    expect(facts.children[0]).toHaveClass("min-w-0");
  });

  test("lays the facts on a grid that follows the header's width, in even rows, never with more columns than facts", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [
        { label: "Owners", value: "Checkout SRE" },
        { label: "Monitor", value: "checkout-api" },
        { label: "Episode", value: "#7" },
        { label: "Grouping", value: "Checkout" },
      ],
    });

    const facts: HTMLElement = getFacts() as HTMLElement;

    expect(facts).toHaveClass(
      "grid",
      "grid-cols-1",
      "border-t",
      "border-gray-100",
      "[@container(min-width:18rem)]:grid-cols-2",
      "[@container(min-width:50rem)]:grid-cols-4",
    );
    // Four facts are two rows of two where three would fit, never three and one.
    expect(facts.className).not.toContain("grid-cols-3");
    // ... and never spread over five columns.
    expect(facts.className).not.toContain("grid-cols-5");
    cleanup();

    renderPanel({
      title: "Checkout latency",
      facts: [
        { label: "Owners", value: "Checkout SRE" },
        { label: "Monitor", value: "checkout-api" },
      ],
    });

    const twoFacts: HTMLElement = getFacts() as HTMLElement;

    expect(twoFacts).toHaveClass("[@container(min-width:18rem)]:grid-cols-2");
    expect(twoFacts.className).not.toContain("grid-cols-3");
  });

  test("labels each fact as the stat tiles under it do: small capitals over the value", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [{ label: "Monitor", value: "checkout-api" }],
    });

    const facts: HTMLElement = getFacts() as HTMLElement;

    expect(facts.querySelector("dt")).toHaveClass(
      "text-xs",
      "font-medium",
      "uppercase",
      "tracking-wide",
      "text-gray-500",
    );
    expect(facts.querySelector("dd")).toHaveClass(
      "text-sm",
      "font-medium",
      "text-gray-900",
    );
  });

  /*
   * Each fact spans two rows of the facts' grid and lays its label and value
   * on them, so a label that wraps ("INCIDENT COMMANDER" in a phone's
   * column) makes the row's label line taller for every fact in it: the
   * values of a row start on one line, each label right above its value.
   */
  test("lays every fact's label and value on two rows the facts beside it share", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [
        { label: "Incident Commander", value: "Maya Chen" },
        { label: "Monitor", value: "checkout-api" },
      ],
    });

    const facts: HTMLElement = getFacts() as HTMLElement;

    // No row gap of its own: each value's own space below it parts the rows.
    expect(facts).toHaveClass("pt-4");
    expect(facts).not.toHaveClass("py-4");
    expect(facts.className).not.toMatch(GAP_Y_CLASS);

    for (const fact of Array.from(facts.children)) {
      expect(fact).toHaveClass("row-span-2", "grid", "grid-rows-subgrid");
      expect(
        Array.from(fact.children).map((part: Element) => {
          return part.tagName;
        }),
      ).toEqual(["DT", "DD"]);
      // The label at the foot of its row, right above its value.
      expect(fact.querySelector("dt")).toHaveClass("self-end", "pb-1.5");
      expect(fact.querySelector("dd")).toHaveClass("pb-4");
      expect(fact.querySelector("dd")).not.toHaveClass("mt-1.5");
    }
  });

  test("renders an element value such as a link", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [
        {
          label: "Episode",
          value: <a href="/dashboard/episodes/7">#7</a>,
        },
      ],
    });

    const link: HTMLElement = screen.getByRole("link", { name: "#7" });

    expect(link).toHaveAttribute("href", "/dashboard/episodes/7");
    expect((getFacts() as HTMLElement).querySelector("dd")).toContainElement(
      link,
    );
  });

  test("renders a decorative icon inside the term", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [
        { label: "Declared", value: "Sep 14", icon: IconProp.Calendar },
        { label: "Monitor", value: "checkout-api" },
      ],
    });

    const groups: Array<Element> = Array.from(
      (getFacts() as HTMLElement).children,
    );

    const declaredIcon: Element | null = groups[0]!.querySelector("dt svg");
    expect(declaredIcon).toHaveClass("h-3.5", "w-3.5", "text-gray-400");
    expect(declaredIcon).toHaveAttribute("aria-hidden", "true");
    expect(groups[1]!.querySelector("svg")).toBeNull();
    // The icon never lands directly in the <div> group or the <dd>.
    expect(groups[0]!.querySelector("dd svg")).toBeNull();
  });

  test("sits below the pills and above the header notice", () => {
    renderPanel({
      title: "Checkout latency",
      severity: { name: "Critical", color: Red500 },
      facts: [{ label: "Declared", value: "Sep 14" }],
      headerNotice: <div data-testid="header-notice">AI is investigating</div>,
    });

    const facts: HTMLElement = getFacts() as HTMLElement;
    const pills: Array<HTMLElement> = screen.getAllByTestId("pill");
    const notice: HTMLElement = screen.getByTestId("header-notice");

    expect(
      pills[0]!.compareDocumentPosition(facts) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      facts.compareDocumentPosition(notice) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(facts).not.toContainElement(notice);
    expect(notice.parentElement).toBe(
      screen.getByTestId("event-header-notice"),
    );
  });

  test("still renders facts when the header has no pills", () => {
    render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        states={[]}
        actions={[]}
        onActionClick={() => {}}
        facts={[{ label: "Created", value: "Sep 14" }]}
      />,
    );

    expect(factPairs(getFacts() as HTMLElement)).toEqual([
      ["Created", "Sep 14"],
    ]);
  });

  test("renders no list and no spacing when facts are missing or empty", () => {
    const { container, rerender } = render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        states={[]}
        actions={[]}
        onActionClick={() => {}}
      />,
    );

    expect(container.querySelector("dl")).toBeNull();

    rerender(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        states={[]}
        actions={[]}
        onActionClick={() => {}}
        facts={[]}
      />,
    );

    expect(container.querySelector("dl")).toBeNull();
    // The existing contract: no stray spacing wrappers without content.
    expect(container.querySelector(".mt-3")).toBeNull();
    expect(container.querySelector(".mt-2\\.5")).toBeNull();
  });

  test("skips facts with an empty value so callers can pass optional ones", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [
        { label: "Declared", value: "Sep 14" },
        { label: "Declared by", value: "" },
        { label: "Monitor", value: "   " },
        { label: "", value: "orphan value" },
        { label: "Episode", value: null as unknown as string },
      ],
    });

    expect(factPairs(getFacts() as HTMLElement)).toEqual([
      ["Declared", "Sep 14"],
    ]);
    expect(screen.queryByText("orphan value")).not.toBeInTheDocument();
  });

  test("renders nothing when every fact is empty", () => {
    const { container } = render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        states={[]}
        actions={[]}
        onActionClick={() => {}}
        facts={[{ label: "Declared by", value: "" }]}
      />,
    );

    expect(container.querySelector("dl")).toBeNull();
  });

  test("draws the facts whether or not the header has a title", () => {
    renderPanel({
      facts: [{ label: "Declared", value: "Sep 14" }],
    });

    expect(factPairs(getFacts() as HTMLElement)).toEqual([
      ["Declared", "Sep 14"],
    ]);
    expect(screen.getByTitle("Number")).toHaveTextContent("INC-42");
  });

  test("translates fact labels but never the values", () => {
    renderPanel({
      title: "Checkout latency",
      facts: [
        { label: "Resolve translation key", value: "Resolve translation key" },
      ],
    });

    expect(factPairs(getFacts() as HTMLElement)).toEqual([
      ["Résoudre", "Resolve translation key"],
    ]);
  });

  test("leaves the actions, pills and step rail intact beside the facts", () => {
    const rendered: RenderedPanel = renderPanel({
      title: "Checkout latency",
      facts: [{ label: "Declared", value: "Sep 14" }],
    });

    fireEvent.click(screen.getByRole("button", { name: "Acknowledge" }));

    expect(rendered.actionClicks).toEqual(["acknowledged"]);
    expect(screen.getByTestId("pill")).toHaveTextContent("Created");
    expect(screen.getByText("Investigating")).toBeInTheDocument();
    expect(getActionGroup()).not.toContainElement(getFacts());
  });
});

/*
 * Secondary actions are the header's non-state buttons - "Declare Incident"
 * on an alert is the first. They share the state buttons' row and size but
 * never their primary look, never reach onActionClick (which would open a
 * state-change modal for a state that does not exist), never change what the
 * main button's menu offers, and stay on screen when no state action is left.
 * A locked one explains itself through a hoverable, focusable wrapper,
 * because a disabled <button> cannot trigger a tooltip.
 */
describe("EventStatusPanel secondary actions", () => {
  const DECLARE_ID: string = "alert-declare-incident-btn";
  const DECLARE_LABEL: string = "Declare Incident";
  const LOCKED_REASON: string =
    "You do not have permission to create this Incident.";

  type MakeSecondaryActionFunction = (
    overrides?: Partial<EventPanelAction> | undefined,
  ) => EventPanelAction;

  const makeSecondaryAction: MakeSecondaryActionFunction = (
    overrides?: Partial<EventPanelAction> | undefined,
  ): EventPanelAction => {
    return {
      id: DECLARE_ID,
      label: DECLARE_LABEL,
      icon: IconProp.Alert,
      onClick: (): void => {},
      ...overrides,
    };
  };

  type GetButtonFunction = (name: string) => HTMLElement;

  const getButton: GetButtonFunction = (name: string): HTMLElement => {
    return screen.getByRole("button", { name: name });
  };

  type IsBeforeFunction = (first: Node, second: Node) => boolean;

  const isBefore: IsBeforeFunction = (first: Node, second: Node): boolean => {
    return Boolean(
      first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING,
    );
  };

  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * First in this block on purpose: React reports a missing list key only
   * once per owner component, so the first render with secondary actions is
   * the one that would warn.
   */
  test("keys each action by its id, so reordering moves rather than relabels them", () => {
    const consoleErrorSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      console,
      "error",
    );

    const first: EventPanelAction = makeSecondaryAction({
      id: "first-secondary-btn",
      label: "First",
    });
    const second: EventPanelAction = makeSecondaryAction({
      id: "second-secondary-btn",
      label: "Second",
      isDisabled: true,
      tooltip: LOCKED_REASON,
    });
    const third: EventPanelAction = makeSecondaryAction({
      id: "third-secondary-btn",
      label: "Third",
    });

    const baseProps: ComponentProps = {
      stateList: StateListType.IncidentState,
      states: defaultStates(),
      identifier: "ALR-12",
      currentStateId: "created",
      actions: defaultActions(),
      onActionClick: (): void => {},
      onStateSelect: (): void => {},
    };

    const { rerender } = render(
      <EventStatusPanel
        {...baseProps}
        secondaryActions={[first, second, third]}
      />,
    );

    const firstNode: HTMLElement = getButton("First");
    const secondWrapper: HTMLElement = screen.getByTestId(
      "second-secondary-btn-disabled-wrapper",
    );
    const thirdNode: HTMLElement = getButton("Third");

    rerender(
      <EventStatusPanel
        {...baseProps}
        secondaryActions={[third, second, first]}
      />,
    );

    // Same DOM nodes, now in the new order.
    expect(getButton("First")).toBe(firstNode);
    expect(getButton("Third")).toBe(thirdNode);
    expect(screen.getByTestId("second-secondary-btn-disabled-wrapper")).toBe(
      secondWrapper,
    );
    expect(firstNode).toHaveAttribute("id", "first-secondary-btn");
    expect(thirdNode).toHaveAttribute("id", "third-secondary-btn");
    expect(isBefore(thirdNode, secondWrapper)).toBe(true);
    expect(isBefore(secondWrapper, firstNode)).toBe(true);

    const keyWarnings: Array<unknown> = consoleErrorSpy.mock.calls.filter(
      (call: Array<unknown>): boolean => {
        return KEY_WARNING_PATTERN.test(String(call[0]));
      },
    );

    expect(keyWarnings).toEqual([]);
  });

  test("renders after the state buttons", () => {
    renderPanel({ secondaryActions: [makeSecondaryAction()] });

    const group: HTMLElement = getActionGroup();
    const acknowledge: HTMLElement = within(group).getByRole("button", {
      name: "Acknowledge",
    });
    const resolve: HTMLElement = within(group).getByRole("button", {
      name: "Resolve",
    });
    const declare: HTMLElement = within(group).getByRole("button", {
      name: DECLARE_LABEL,
    });
    const otherStates: HTMLElement = within(group).getByRole("button", {
      name: "Change State",
    });

    expect(within(group).getAllByRole("button")).toEqual([
      acknowledge,
      otherStates,
      resolve,
      declare,
    ]);
    // Beside the state buttons, in the same place - not nested further.
    expect(declare.parentElement).toBe(resolve.parentElement);
    expect(declare.parentElement).toBe(
      screen.getByTestId("event-header-buttons"),
    );
  });

  test("is a native button with its id and label as title", () => {
    renderPanel({ secondaryActions: [makeSecondaryAction()] });

    const declare: HTMLElement = getButton(DECLARE_LABEL);

    expect(declare.tagName).toBe("BUTTON");
    expect(declare).toHaveAttribute("type", "button");
    expect(declare).toHaveAttribute("id", DECLARE_ID);
    expect(declare).toHaveAttribute("title", DECLARE_LABEL);
    expect(declare).toBeEnabled();
    expect(declare).toHaveAttribute("aria-disabled", "false");
    expect(declare.querySelector("span")).toHaveClass("truncate");
    expect(declare.querySelector("span")).toHaveTextContent(DECLARE_LABEL);
  });

  test("uses the state buttons' base classes with the neutral, never the indigo, look", () => {
    // Without other states to pick, the main button has no chevron joined to it.
    renderPanel({
      onStateSelect: undefined,
      secondaryActions: [makeSecondaryAction()],
    });

    const acknowledge: HTMLElement = getButton("Acknowledge");
    // DANGER renders neutral, so Resolve is the neutral reference.
    const resolve: HTMLElement = getButton("Resolve");
    const declare: HTMLElement = getButton(DECLARE_LABEL);

    const primaryVariantClasses: Array<string> = [
      "border-indigo-600",
      "bg-indigo-600",
      "text-white",
      "hover:border-indigo-700",
      "hover:bg-indigo-700",
    ];
    const baseClasses: Array<string> = acknowledge.className
      .split(/\s+/)
      .filter((className: string): boolean => {
        return (
          className.length > 0 && !primaryVariantClasses.includes(className)
        );
      });

    expect(baseClasses).toEqual(
      expect.arrayContaining(["inline-flex", "min-h-9", "min-w-[7rem]"]),
    );
    expect(declare).toHaveClass(...baseClasses);
    expect(declare.className).toBe(resolve.className);
    expect(declare).toHaveClass(
      "border-gray-300",
      "bg-white",
      "text-gray-700",
      "hover:bg-gray-50",
    );
    expect(declare).not.toHaveClass(
      "bg-indigo-600",
      "border-indigo-600",
      "text-white",
      "pointer-events-none",
      "w-full",
    );
    expect(declare).not.toHaveAttribute("style");

    // The state action stays the one primary button in the row.
    const primaryButtons: Array<HTMLElement> = within(getActionGroup())
      .getAllByRole("button")
      .filter((button: HTMLElement): boolean => {
        return button.classList.contains("bg-indigo-600");
      });

    expect(primaryButtons).toEqual([acknowledge]);
  });

  test("translates its label like the state labels", () => {
    renderPanel({
      secondaryActions: [
        makeSecondaryAction({ label: "Resolve translation key" }),
      ],
    });

    const translated: HTMLElement = getButton("Résoudre");

    expect(translated).toHaveAttribute("id", DECLARE_ID);
    expect(translated).toHaveAttribute("title", "Résoudre");
    expect(
      screen.queryByRole("button", { name: "Resolve translation key" }),
    ).not.toBeInTheDocument();
  });

  test("renders its icon at the state buttons' icon size, and none when it has no icon", () => {
    renderPanel({
      secondaryActions: [
        makeSecondaryAction(),
        makeSecondaryAction({
          id: "iconless-secondary-btn",
          label: "Iconless",
          icon: undefined,
        }),
      ],
    });

    const declareIcon: SVGElement | null =
      getButton(DECLARE_LABEL).querySelector("svg");
    const acknowledgeIcon: SVGElement | null =
      getButton("Acknowledge").querySelector("svg");

    expect(declareIcon).not.toBeNull();
    expect(declareIcon).toHaveClass("h-4", "w-4", "shrink-0");
    expect(declareIcon?.innerHTML).not.toEqual(acknowledgeIcon?.innerHTML);
    expect(getButton("Iconless").querySelector("svg")).toBeNull();
  });

  test("calls its own onClick exactly once and never the state callbacks", () => {
    const onDeclare: MockFunction = getJestMockFunction();
    const rendered: RenderedPanel = renderPanel({
      secondaryActions: [makeSecondaryAction({ onClick: onDeclare })],
    });

    fireEvent.click(getButton(DECLARE_LABEL));

    expect(onDeclare).toHaveBeenCalledTimes(1);
    expect(onDeclare).toHaveBeenCalledWith();
    expect(rendered.actionClicks).toEqual([]);
    expect(rendered.stateSelections).toEqual([]);
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();

    // The state buttons beside it still report their own states only.
    fireEvent.click(getButton("Acknowledge"));

    expect(rendered.actionClicks).toEqual(["acknowledged"]);
    expect(onDeclare).toHaveBeenCalledTimes(1);
  });

  test("never reaches onActionClick even when its id matches a state id", () => {
    const onClick: MockFunction = getJestMockFunction();
    const rendered: RenderedPanel = renderPanel({
      secondaryActions: [
        makeSecondaryAction({
          id: "resolved",
          label: "Look-alike",
          onClick: onClick,
        }),
      ],
    });

    fireEvent.click(getButton("Look-alike"));

    expect(onClick).toHaveBeenCalledTimes(1);
    expect(rendered.actionClicks).toEqual([]);
  });

  test("leaves the menu of states exactly as it was", () => {
    renderPanel();

    const withoutSecondary: Array<string> = menuChoiceNames(openMenu());

    cleanup();

    renderPanel({ secondaryActions: [makeSecondaryAction()] });

    const menu: HTMLElement = openMenu();

    expect(withoutSecondary).toEqual(["Investigating"]);
    expect(menuChoiceNames(menu)).toEqual(withoutSecondary);
    expect(within(menu).queryByText(DECLARE_LABEL)).not.toBeInTheDocument();
  });

  test.each(["investigating", "acknowledged", "resolved", "created"])(
    "does not hide the %s state from the menu when an action shares its id",
    (sharedId: string) => {
      renderPanel({
        actions: defaultActions().slice(0, 1),
        secondaryActions: [
          makeSecondaryAction({ id: sharedId, label: "Look-alike" }),
        ],
      });

      expect(menuChoiceNames(openMenu())).toEqual([
        "Investigating",
        "Resolved",
      ]);
    },
  );

  test("reports a menu selection as a state change, not a secondary click", () => {
    const onDeclare: MockFunction = getJestMockFunction();
    const rendered: RenderedPanel = renderPanel({
      secondaryActions: [makeSecondaryAction({ onClick: onDeclare })],
    });

    fireEvent.click(getMenuChoice(openMenu(), "Investigating"));

    expect(rendered.stateSelections).toEqual(["investigating"]);
    expect(onDeclare).not.toHaveBeenCalled();
  });

  test("does not conjure a menu when every other state already has a button", () => {
    renderPanel({
      states: [
        makeState("created", "Created"),
        makeState("acknowledged", "Acknowledged"),
        makeState("resolved", "Resolved"),
      ],
      secondaryActions: [makeSecondaryAction()],
    });

    expectNoStateMenu();
    expect(within(getActionGroup()).getAllByRole("button")).toEqual([
      getButton("Acknowledge"),
      getButton("Resolve"),
      getButton(DECLARE_LABEL),
    ]);
  });

  test("stays on a resolved event, where it is the only button", () => {
    const onDeclare: MockFunction = getJestMockFunction();

    renderPanel({
      currentStateId: "resolved",
      actions: [],
      secondaryActions: [makeSecondaryAction({ onClick: onDeclare })],
    });

    const group: HTMLElement = getActionGroup();
    const declare: HTMLElement = getButton(DECLARE_LABEL);

    expect(within(group).getAllByRole("button")).toEqual([declare]);
    expect(declare).toBeEnabled();

    fireEvent.click(declare);

    expect(onDeclare).toHaveBeenCalledTimes(1);
  });

  test("renders even when the panel has no states at all", () => {
    render(
      <EventStatusPanel
        stateList={StateListType.IncidentState}
        title="Database latency"
        states={[]}
        actions={[]}
        onActionClick={() => {}}
        secondaryActions={[makeSecondaryAction()]}
      />,
    );

    expect(within(getActionGroup()).getAllByRole("button")).toEqual([
      getButton(DECLARE_LABEL),
    ]);
  });

  test.each([
    ["undefined", undefined],
    ["an empty list", []],
  ])(
    "renders nothing extra when secondaryActions is %s",
    (_label: string, secondaryActions: Array<EventPanelAction> | undefined) => {
      renderPanel({ secondaryActions: secondaryActions });

      const group: HTMLElement = getActionGroup();

      expect(within(group).getAllByRole("button")).toEqual([
        getButton("Acknowledge"),
        getStateMenuTrigger(),
        getButton("Resolve"),
      ]);
      expect(document.getElementById(DECLARE_ID)).toBeNull();
      expect(
        document.querySelector('[data-testid$="-disabled-wrapper"]'),
      ).toBeNull();
    },
  );

  test("is disabled with the rest of the panel, and a click does nothing", () => {
    const onDeclare: MockFunction = getJestMockFunction();

    renderPanel({
      isDisabled: true,
      secondaryActions: [makeSecondaryAction({ onClick: onDeclare })],
    });

    const declare: HTMLElement = getButton(DECLARE_LABEL);

    expect(declare).toBeDisabled();
    expect(declare).toHaveAttribute("aria-disabled", "true");
    // No reason to show, so no wrapper and the label stays as the title.
    expect(screen.queryByTestId(`${DECLARE_ID}-disabled-wrapper`)).toBeNull();
    expect(declare).toHaveAttribute("title", DECLARE_LABEL);

    fireEvent.click(declare);

    expect(onDeclare).not.toHaveBeenCalled();
  });

  test("gets the tooltip wrapper when the panel is disabled and the action carries a reason", () => {
    renderPanel({
      isDisabled: true,
      secondaryActions: [makeSecondaryAction({ tooltip: LOCKED_REASON })],
    });

    const wrapper: HTMLElement = screen.getByTestId(
      `${DECLARE_ID}-disabled-wrapper`,
    );

    expect(wrapper).toContainElement(getButton(DECLARE_LABEL));
    expect(getButton(DECLARE_LABEL)).toBeDisabled();
  });

  test.each([
    ["no tooltip", undefined],
    ["an empty tooltip", ""],
  ])(
    "a disabled action with %s is disabled in place, with no wrapper",
    (_label: string, tooltip: string | undefined) => {
      const onDeclare: MockFunction = getJestMockFunction();
      const rendered: RenderedPanel = renderPanel({
        secondaryActions: [
          makeSecondaryAction({
            isDisabled: true,
            tooltip: tooltip,
            onClick: onDeclare,
          }),
        ],
      });

      const declare: HTMLElement = getButton(DECLARE_LABEL);

      expect(declare).toBeDisabled();
      expect(declare).toHaveAttribute("aria-disabled", "true");
      expect(declare).toHaveAttribute("title", DECLARE_LABEL);
      expect(declare).not.toHaveClass("pointer-events-none", "w-full");
      expect(declare.parentElement).toBe(
        screen.getByTestId("event-header-buttons"),
      );
      expect(screen.queryByTestId(`${DECLARE_ID}-disabled-wrapper`)).toBeNull();

      fireEvent.click(declare);

      expect(onDeclare).not.toHaveBeenCalled();
      // Only this action is locked; the state controls still work.
      expect(getButton("Acknowledge")).toBeEnabled();
      expect(getButton("Resolve")).toBeEnabled();
      expect(getStateMenuTrigger()).toBeEnabled();

      fireEvent.click(getButton("Resolve"));

      expect(rendered.actionClicks).toEqual(["resolved"]);
    },
  );

  test("a disabled action with a reason hands the pointer and focus to a wrapper", () => {
    renderPanel({
      secondaryActions: [
        makeSecondaryAction({ isDisabled: true, tooltip: LOCKED_REASON }),
      ],
    });

    const group: HTMLElement = getActionGroup();
    const wrapper: HTMLElement = screen.getByTestId(
      `${DECLARE_ID}-disabled-wrapper`,
    );
    const declare: HTMLElement = getButton(DECLARE_LABEL);

    expect(wrapper.tagName).toBe("SPAN");
    expect(wrapper).toHaveAttribute("tabindex", "0");
    expect(wrapper.tabIndex).toBe(0);
    expect(wrapper).toHaveClass(
      "inline-flex",
      "min-w-[7rem]",
      "max-w-full",
      "flex-auto",
      "rounded-md",
      "[@container(min-width:36rem)]:max-w-80",
      "[@container(min-width:36rem)]:flex-none",
    );
    expect(declare.parentElement).toBe(wrapper);
    expect(wrapper.parentElement).toBe(
      screen.getByTestId("event-header-buttons"),
    );
    expect(group).toContainElement(wrapper);

    // Taken out of hit-testing so the wrapper receives the hover.
    expect(declare).toHaveClass("pointer-events-none", "w-full");
    // The tooltip carries the message; a native title would compete with it.
    expect(declare).not.toHaveAttribute("title");
    expect(declare).toBeDisabled();
    expect(declare).toHaveAttribute("aria-disabled", "true");
    // Still the neutral look.
    expect(declare).toHaveClass("border-gray-300", "bg-white", "text-gray-700");
    expect(declare).not.toHaveClass("bg-indigo-600");

    // Still after the state buttons.
    expect(isBefore(getButton("Resolve"), wrapper)).toBe(true);
  });

  test("shows the reason when the wrapper is hovered", () => {
    renderPanel({
      secondaryActions: [
        makeSecondaryAction({ isDisabled: true, tooltip: LOCKED_REASON }),
      ],
    });

    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();

    fireEvent.mouseEnter(screen.getByTestId(`${DECLARE_ID}-disabled-wrapper`));

    expect(screen.getByRole("tooltip")).toHaveTextContent(LOCKED_REASON);
  });

  test("shows the reason when the wrapper is focused from the keyboard", () => {
    renderPanel({
      secondaryActions: [
        makeSecondaryAction({ isDisabled: true, tooltip: LOCKED_REASON }),
      ],
    });

    const wrapper: HTMLElement = screen.getByTestId(
      `${DECLARE_ID}-disabled-wrapper`,
    );

    wrapper.focus();

    expect(document.activeElement).toBe(wrapper);

    fireEvent.focus(wrapper);

    expect(screen.getByRole("tooltip")).toHaveTextContent(LOCKED_REASON);
  });

  test("translates the reason like the label", () => {
    renderPanel({
      secondaryActions: [
        makeSecondaryAction({
          isDisabled: true,
          tooltip: "Resolve translation key",
        }),
      ],
    });

    fireEvent.mouseEnter(screen.getByTestId(`${DECLARE_ID}-disabled-wrapper`));

    expect(screen.getByRole("tooltip")).toHaveTextContent("Résoudre");
    expect(screen.getByRole("tooltip")).not.toHaveTextContent(
      "Resolve translation key",
    );
  });

  test("a click on a locked action with a reason does nothing", () => {
    const onDeclare: MockFunction = getJestMockFunction();
    const rendered: RenderedPanel = renderPanel({
      secondaryActions: [
        makeSecondaryAction({
          isDisabled: true,
          tooltip: LOCKED_REASON,
          onClick: onDeclare,
        }),
      ],
    });

    fireEvent.click(screen.getByTestId(`${DECLARE_ID}-disabled-wrapper`));
    fireEvent.click(getButton(DECLARE_LABEL));

    expect(onDeclare).not.toHaveBeenCalled();
    expect(rendered.actionClicks).toEqual([]);
  });

  test("an enabled action ignores its tooltip and gets no wrapper", () => {
    renderPanel({
      secondaryActions: [makeSecondaryAction({ tooltip: LOCKED_REASON })],
    });

    const declare: HTMLElement = getButton(DECLARE_LABEL);

    expect(screen.queryByTestId(`${DECLARE_ID}-disabled-wrapper`)).toBeNull();
    expect(declare.parentElement).toBe(
      screen.getByTestId("event-header-buttons"),
    );
    expect(declare).toBeEnabled();
    expect(declare).toHaveAttribute("title", DECLARE_LABEL);
    expect(declare).not.toHaveClass("pointer-events-none");
  });

  test.each([
    ["titled", "Database latency"],
    ["compact", undefined],
  ])("works in the %s layout", (_layout: string, title: string | undefined) => {
    const onDeclare: MockFunction = getJestMockFunction();

    renderPanel({
      title: title,
      secondaryActions: [
        makeSecondaryAction({ onClick: onDeclare }),
        makeSecondaryAction({
          id: "locked-secondary-btn",
          label: "Locked",
          isDisabled: true,
          tooltip: LOCKED_REASON,
        }),
      ],
    });

    if (title) {
      expect(
        screen.getByRole("heading", { level: 2, name: title }),
      ).toBeInTheDocument();
    } else {
      expect(
        screen.queryByRole("heading", { level: 2 }),
      ).not.toBeInTheDocument();
    }

    const group: HTMLElement = getActionGroup();
    const declare: HTMLElement = getButton(DECLARE_LABEL);
    const locked: HTMLElement = getButton("Locked");

    expect(within(group).getAllByRole("button")).toEqual([
      getButton("Acknowledge"),
      getStateMenuTrigger(),
      getButton("Resolve"),
      declare,
      locked,
    ]);
    expect(
      within(group).getByTestId("locked-secondary-btn-disabled-wrapper"),
    ).toContainElement(locked);

    fireEvent.click(declare);

    expect(onDeclare).toHaveBeenCalledTimes(1);
  });

  test("keeps several secondary actions in caller order, each with its own handler", () => {
    const onFirst: MockFunction = getJestMockFunction();
    const onSecond: MockFunction = getJestMockFunction();
    const onThird: MockFunction = getJestMockFunction();

    const rendered: RenderedPanel = renderPanel({
      secondaryActions: [
        makeSecondaryAction({
          id: "first-secondary-btn",
          label: "First",
          onClick: onFirst,
        }),
        makeSecondaryAction({
          id: "second-secondary-btn",
          label: "Second",
          onClick: onSecond,
          isDisabled: true,
          tooltip: LOCKED_REASON,
        }),
        makeSecondaryAction({
          id: "third-secondary-btn",
          label: "Third",
          onClick: onThird,
        }),
      ],
    });

    const group: HTMLElement = getActionGroup();
    const first: HTMLElement = getButton("First");
    const second: HTMLElement = getButton("Second");
    const third: HTMLElement = getButton("Third");

    expect(within(group).getAllByRole("button")).toEqual([
      getButton("Acknowledge"),
      getStateMenuTrigger(),
      getButton("Resolve"),
      first,
      second,
      third,
    ]);
    expect(first).toHaveAttribute("id", "first-secondary-btn");
    expect(second).toHaveAttribute("id", "second-secondary-btn");
    expect(third).toHaveAttribute("id", "third-secondary-btn");

    fireEvent.click(third);
    fireEvent.click(second);
    fireEvent.click(first);

    expect(onFirst).toHaveBeenCalledTimes(1);
    expect(onSecond).not.toHaveBeenCalled();
    expect(onThird).toHaveBeenCalledTimes(1);
    expect(onThird.mock.invocationCallOrder[0]!).toBeLessThan(
      onFirst.mock.invocationCallOrder[0]!,
    );
    expect(rendered.actionClicks).toEqual([]);
  });
});

/*
 * "Can you please add colours to incident state as well?" The header's
 * "Change state to" menu is where a state is picked on an incident, alert,
 * episode or scheduled maintenance event, so it shows each state's colour
 * the way the state dropdowns do.
 */
describe("EventStatusPanel state menu colours", () => {
  type MenuDotColorFunction = (choice: HTMLElement) => string | undefined;

  // jsdom reports inline colours as rgb(); the states are written in hex.
  const menuDotColor: MenuDotColorFunction = (
    choice: HTMLElement,
  ): string | undefined => {
    const dot: HTMLElement | null = choice.querySelector<HTMLElement>(
      '[data-testid="more-menu-item-color"] span[style]',
    );

    if (!dot) {
      return undefined;
    }

    const match: RegExpMatchArray | null = dot.style.backgroundColor.match(
      /rgb\((\d+),\s*(\d+),\s*(\d+)\)/,
    );

    if (!match) {
      return dot.style.backgroundColor;
    }

    return (
      "#" +
      [match[1], match[2], match[3]]
        .map((part: string | undefined): string => {
          return Number(part).toString(16).padStart(2, "0");
        })
        .join("")
    );
  };

  test("each state in the menu shows its own colour", () => {
    renderPanel({ actions: defaultActions().slice(0, 1) });

    const menu: HTMLElement = openMenu();

    expect(
      getMenuChoices(menu).map((choice: HTMLElement) => {
        return [choice.textContent?.trim(), menuDotColor(choice)];
      }),
    ).toEqual([
      ["Investigating", INVESTIGATING_COLOR.toString()],
      ["Resolved", RESOLVED_COLOR.toString()],
    ]);
  });

  test("the dot does not change what a state is called or what picking it does", () => {
    const rendered: RenderedPanel = renderPanel();

    const menu: HTMLElement = openMenu();
    const investigating: HTMLElement = getMenuChoice(menu, "Investigating");

    expect(investigating).toHaveAccessibleName("Investigating");

    fireEvent.click(investigating);

    expect(rendered.stateSelections).toEqual(["investigating"]);
  });

  test("a state without a colour gets no dot, rather than an empty one", () => {
    renderPanel({
      states: [
        makeState("created", "Created"),
        makeState("acknowledged", "Acknowledged"),
        {
          id: "triaged",
          name: "Triaged",
          color: undefined as unknown as Color,
        },
      ],
    });

    const choice: HTMLElement = getMenuChoice(openMenu(), "Triaged");

    expect(menuDotColor(choice)).toBeUndefined();
  });
});

/*
 * A FACT CHANGED RIGHT THERE (#10195): the commander's name hands the role
 * on, and while it is pointed at, focused or open, a pencil fades in after
 * the role's label - so the label and the name read as one thing to
 * change. The pencil is decoration: the name's own label says what it does.
 */
describe("EventStatusPanel a fact changed right where it is shown", () => {
  const editableFact: () => ComponentProps["facts"] =
    (): ComponentProps["facts"] => {
      return [
        {
          label: "Incident Commander",
          isLabelTyped: true,
          icon: IconProp.ShieldCheck,
          isEditableInPlace: true,
          value: (
            <button
              type="button"
              {...{ [EVENT_HEADER_FACT_EDITOR_ATTRIBUTE]: "true" }}
            >
              Maya Chen
            </button>
          ),
        },
        { label: "Monitor", value: "checkout-api" },
      ];
    };

  test("its label ends with a pencil that only its control lights up", () => {
    renderPanel({ facts: editableFact() });

    const facts: HTMLElement = screen.getByTestId("event-status-facts");
    const hints: Array<HTMLElement> = within(facts).getAllByTestId(
      "event-header-fact-edit-hint",
    );

    // One pencil, after the commander's label, and none after the monitor's.
    expect(hints).toHaveLength(1);

    const label: HTMLElement = hints[0]!.closest("dt") as HTMLElement;
    expect(label).toHaveTextContent("Incident Commander");
    expect(label.lastElementChild).toBe(hints[0]);

    // Decoration: never read out.
    expect(hints[0]).toHaveAttribute("aria-hidden", "true");

    const pencil: SVGElement = hints[0]!.querySelector("svg") as SVGElement;
    for (const className of EVENT_HEADER_FACT_EDIT_HINT_CLASS_NAME.split(" ")) {
      expect(pencil).toHaveClass(className);
    }

    // The fact holds the group its pencil answers to.
    const fact: HTMLElement = label.parentElement as HTMLElement;
    expect(fact).toHaveClass(EVENT_HEADER_EDITABLE_FACT_CLASS_NAME);
    expect(
      within(fact).getByRole("button", { name: "Maya Chen" }),
    ).toHaveAttribute(EVENT_HEADER_FACT_EDITOR_ATTRIBUTE, "true");
  });

  test("hidden at rest, it shows while the control is pointed at, focused from the keyboard, or open", () => {
    expect(EVENT_HEADER_FACT_EDIT_HINT_CLASS_NAME).toContain("opacity-0");

    for (const state of [":hover", ":focus-visible", "[aria-expanded=true]"]) {
      expect(EVENT_HEADER_FACT_EDIT_HINT_CLASS_NAME).toContain(
        `group-has-[[${EVENT_HEADER_FACT_EDITOR_ATTRIBUTE}]${state}]/fact:opacity-100`,
      );
    }

    // The group the pencil answers to is the fact's, by name.
    expect(EVENT_HEADER_EDITABLE_FACT_CLASS_NAME).toBe("group/fact");
  });

  test("a fact that is not changed there has no pencil and no group", () => {
    renderPanel({
      facts: [
        {
          label: "Incident Commander",
          isLabelTyped: true,
          value: "Maya Chen",
        },
      ],
    });

    const facts: HTMLElement = screen.getByTestId("event-status-facts");

    expect(
      within(facts).queryByTestId("event-header-fact-edit-hint"),
    ).toBeNull();
    expect(facts.querySelector(".group\\/fact")).toBeNull();
  });
});

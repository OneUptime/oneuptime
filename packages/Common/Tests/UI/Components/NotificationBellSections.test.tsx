import NotificationBell, {
  BADGE_COLOR_CLASS_NAMES,
} from "../../../UI/Components/HeaderAlert/NotificationBell/NotificationBell";
import {
  NOTIFICATION_BELL_HEADINGS,
  NOTIFICATION_BELL_SECTIONS,
  NotificationBellSection,
  NotificationItem,
  getNotificationBellBadge,
} from "../../../UI/Components/HeaderAlert/NotificationBell/NotificationItem";
import { HeaderAlertType } from "../../../UI/Components/HeaderAlert/HeaderAlert";
import IconProp from "../../../Types/Icon/IconProp";
import { findNestedControls } from "../../Helpers/NestedControls";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";
import "@testing-library/jest-dom";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import React from "react";

/*
 * THE BELL'S PARTS (#7040, #16253, #16262): which part draws an item, what
 * the mark on the bell says - a red number for what waits for the reader, a
 * dot for the rest - and an item that says why it is there and can be put
 * away: "Finish setting up your notifications", amber, under On-Call, with
 * Hide.
 */

afterEach(() => {
  cleanup();
});

type User = ReturnType<typeof userEvent.setup>;

const item: (
  id: string,
  section: NotificationBellSection,
  extra?: Partial<NotificationItem>,
) => NotificationItem = (
  id: string,
  section: NotificationBellSection,
  extra?: Partial<NotificationItem>,
): NotificationItem => {
  return {
    id: id,
    icon: IconProp.Bell,
    title: `${id} title`,
    count: 1,
    alertType: HeaderAlertType.INFO,
    section: section,
    ...extra,
  };
};

// Three incidents and four alerts of the reader's, and what others have.
const INCIDENTS: NotificationItem = item(
  "incidents",
  NotificationBellSection.WaitingForYou,
  { count: 3, alertType: HeaderAlertType.ERROR },
);
const ALERTS: NotificationItem = item(
  "alerts",
  NotificationBellSection.WaitingForYou,
  { count: 4, alertType: HeaderAlertType.ERROR },
);
const OTHERS: NotificationItem = item(
  "incidentsForOthers",
  NotificationBellSection.WaitingForOthers,
  { count: 12, alertType: HeaderAlertType.WARNING },
);
const ON_DUTY: NotificationItem = item(
  "oncall",
  NotificationBellSection.OnCall,
  { alertType: HeaderAlertType.SUCCESS },
);
const EXCEPTIONS: NotificationItem = item(
  "exceptions",
  NotificationBellSection.InThisProject,
  { count: 5, alertType: HeaderAlertType.WARNING },
);
const INVITATION: NotificationItem = item(
  "invitations",
  NotificationBellSection.Information,
);
const SETUP: NotificationItem = item("setup", NotificationBellSection.OnCall, {
  title: "Finish setting up your notifications",
  description: "Nothing can reach you yet.",
  alertType: HeaderAlertType.WARNING,
  dismissTitle: "Hide for a week",
});

const drawBell: (items: Array<NotificationItem>) => HTMLElement = (
  items: Array<NotificationItem>,
): HTMLElement => {
  render(<NotificationBell items={items} onItemClick={() => {}} />);

  return screen.getByRole("button", { name: "View notifications" });
};

test("the panel's parts, in the order they are drawn, the reader's own first", () => {
  expect(
    NOTIFICATION_BELL_SECTIONS.map(
      (section: NotificationBellSection): string => {
        return NOTIFICATION_BELL_HEADINGS[section];
      },
    ),
  ).toEqual([
    "Waiting for you",
    "Waiting for others",
    "On-Call",
    "In this project",
    "Information",
  ]);
});

describe("the mark on the bell", () => {
  test("REGRESSION #16253: a red number counts every item that waits for the reader, not the lines they are on", () => {
    expect(getNotificationBellBadge([INCIDENTS, ALERTS])).toEqual({
      count: 7,
      alertType: HeaderAlertType.ERROR,
    });
  });

  test("the number holds nothing else: not what waits for others, not the project's, not what is only to read", () => {
    expect(
      getNotificationBellBadge([
        INCIDENTS,
        OTHERS,
        ON_DUTY,
        SETUP,
        EXCEPTIONS,
        INVITATION,
      ]),
    ).toEqual({ count: 3, alertType: HeaderAlertType.ERROR });
  });

  test("#16262: with nothing of the reader's, others' open work is an amber dot without a number", () => {
    expect(getNotificationBellBadge([OTHERS, INVITATION])).toEqual({
      count: null,
      alertType: HeaderAlertType.WARNING,
    });
  });

  test("so is what asks for somebody's attention: an exception, an on-call setup to finish", () => {
    expect(getNotificationBellBadge([EXCEPTIONS])).toEqual({
      count: null,
      alertType: HeaderAlertType.WARNING,
    });
    expect(getNotificationBellBadge([ON_DUTY, SETUP])).toEqual({
      count: null,
      alertType: HeaderAlertType.WARNING,
    });
  });

  test("what is only to read is a gray dot", () => {
    expect(getNotificationBellBadge([ON_DUTY, INVITATION])).toEqual({
      count: null,
      alertType: HeaderAlertType.INFO,
    });
  });

  test("being on duty marks nothing, and neither does nothing", () => {
    expect(getNotificationBellBadge([ON_DUTY])).toBeNull();
    expect(getNotificationBellBadge([])).toBeNull();
  });

  test("an item with nothing to count is left out", () => {
    expect(
      getNotificationBellBadge([
        { ...INCIDENTS, count: 0 },
        { ...OTHERS, count: 0 },
        INVITATION,
      ]),
    ).toEqual({ count: null, alertType: HeaderAlertType.INFO });
  });

  test("the number is drawn white on a red it reads on, and said after the button's name", () => {
    const bell: HTMLElement = drawBell([INCIDENTS, ALERTS]);
    const badge: HTMLElement = screen.getByTestId("notification-bell-count");

    expect(badge).toHaveTextContent(/^7$/);
    // White on red-500 is 3.8:1; on red-600 it is 4.8:1.
    expect(BADGE_COLOR_CLASS_NAMES[HeaderAlertType.ERROR]).toBe("bg-red-600");
    expect(badge).toHaveClass("bg-red-600", "text-white");
    expect(badge).toHaveAttribute("aria-hidden", "true");
    expect(bell).toHaveAccessibleDescription("7 items are waiting for you.");
    expect(screen.queryByTestId("notification-bell-dot")).toBeNull();
  });

  test("one item is one item, in the singular", () => {
    expect(drawBell([{ ...INCIDENTS, count: 1 }])).toHaveAccessibleDescription(
      "1 item is waiting for you.",
    );
  });

  test("a hundred items fit: the mark grows with its number, and stops at 99+", () => {
    drawBell([{ ...ALERTS, count: 4594 }]);

    const badge: HTMLElement = screen.getByTestId("notification-bell-count");

    expect(badge).toHaveTextContent("99+");
    // As wide as its words need, never a fixed circle they run out of.
    expect(badge).toHaveClass("min-w-5", "px-1");
    expect(badge).not.toHaveClass("w-5");
  });

  test("a dot has its colour and no number, and says that nothing waits for the reader", () => {
    const bell: HTMLElement = drawBell([OTHERS]);
    const dot: HTMLElement = screen.getByTestId("notification-bell-dot");

    expect(dot).toHaveClass("bg-amber-600");
    expect(dot).toBeEmptyDOMElement();
    expect(bell).toHaveAccessibleDescription(
      "Nothing is waiting for you, but there are other notifications.",
    );
    expect(screen.queryByTestId("notification-bell-count")).toBeNull();
  });

  test("without a mark the bell says only its name", () => {
    const bell: HTMLElement = drawBell([]);

    expect(bell).not.toHaveAttribute("aria-describedby");
    expect(screen.queryByTestId("notification-bell-count")).toBeNull();
    expect(screen.queryByTestId("notification-bell-dot")).toBeNull();
  });
});

describe("the panel", () => {
  test("draws each part under its heading, the reader's own work first and the others' below it", async () => {
    const user: User = userEvent.setup();

    // In no order: each part takes its own.
    await user.click(
      drawBell([
        INVITATION,
        EXCEPTIONS,
        ON_DUTY,
        { ...SETUP, onDismiss: () => {} },
        OTHERS,
        INCIDENTS,
      ]),
    );

    const headings: Array<string> = screen
      .getAllByText(
        /^(Waiting for you|Waiting for others|On-Call|In this project|Information)$/,
      )
      .map((element: HTMLElement): string => {
        return element.textContent || "";
      });

    expect(headings).toEqual([
      "Waiting for you",
      "Waiting for others",
      "On-Call",
      "In this project",
      "Information",
    ]);

    const onCall: HTMLElement = screen
      .getByText("On-Call")
      .closest("div.py-2") as HTMLElement;
    const opened: Array<string> = within(onCall)
      .getAllByRole("button")
      .map((button: HTMLElement): string => {
        return button.getAttribute("data-testid") || "";
      });

    // The duty first, as it was given, then the setup item and its Hide.
    expect(opened).toEqual([
      "notification-bell-item-oncall",
      "notification-bell-item-setup",
      "notification-bell-item-setup-dismiss",
    ]);
  });

  test("a part with nothing to show has no heading", async () => {
    const user: User = userEvent.setup();

    await user.click(drawBell([INCIDENTS, { ...OTHERS, count: 0 }]));

    expect(screen.getByText("Waiting for you")).toBeInTheDocument();
    expect(screen.queryByText("Waiting for others")).toBeNull();
  });

  test("what waits for others is drawn quieter than what waits for the reader: no fill, no red", async () => {
    const user: User = userEvent.setup();

    await user.click(drawBell([INCIDENTS, OTHERS]));

    expect(screen.getByTestId("notification-bell-item-incidents")).toHaveClass(
      "bg-red-50",
      "border-red-200",
    );

    const others: HTMLElement = screen.getByTestId(
      "notification-bell-item-incidentsForOthers",
    );

    expect(others).toHaveClass("bg-white", "border-gray-200");
    expect(others.outerHTML).not.toMatch(/red-/);
    expect(screen.getByText("incidentsForOthers title")).toHaveClass(
      "text-gray-700",
    );
    // Its icon has the colour of the dot it puts on the bell.
    expect(others.querySelector("svg")).toHaveClass("text-amber-600");
  });

  test("an item says why it is there under its title, and opens on a click", async () => {
    const user: User = userEvent.setup();
    const onItemClick: Mock<(clicked: NotificationItem) => void> = jest.fn();

    render(<NotificationBell items={[SETUP]} onItemClick={onItemClick} />);

    await user.click(
      screen.getByRole("button", { name: "View notifications" }),
    );

    expect(
      screen.getByTestId("notification-bell-item-setup-description"),
    ).toHaveTextContent("Nothing can reach you yet.");
    expect(
      screen.getByTestId("notification-bell-item-setup-description"),
    ).toHaveClass("text-xs", "text-amber-800");

    await user.click(screen.getByTestId("notification-bell-item-setup"));

    expect(onItemClick).toHaveBeenCalledWith(SETUP);
  });

  test("Hide is a button of its own beside the item: it puts it away and opens nothing", async () => {
    const user: User = userEvent.setup();
    const onItemClick: Mock<(clicked: NotificationItem) => void> = jest.fn();
    const onDismiss: Mock<() => void> = jest.fn();

    const { container } = render(
      <NotificationBell
        items={[{ ...SETUP, onDismiss: onDismiss }]}
        onItemClick={onItemClick}
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "View notifications" }),
    );

    const hide: HTMLElement = screen.getByRole("button", {
      name: "Hide for a week",
    });

    await user.click(hide);

    expect(onDismiss).toHaveBeenCalledTimes(1);
    expect(onItemClick).not.toHaveBeenCalled();
    // Never a control inside another.
    expect(findNestedControls(container)).toEqual([]);
  });

  test("a keyboard reaches the item, then its Hide, and presses each", async () => {
    const user: User = userEvent.setup();
    const onItemClick: Mock<(clicked: NotificationItem) => void> = jest.fn();
    const onDismiss: Mock<() => void> = jest.fn();

    render(
      <NotificationBell
        items={[{ ...SETUP, onDismiss: onDismiss }]}
        onItemClick={onItemClick}
      />,
    );

    await user.tab();
    await user.keyboard("{Enter}");
    await user.tab();

    expect(screen.getByTestId("notification-bell-item-setup")).toHaveFocus();

    await user.tab();

    expect(
      screen.getByTestId("notification-bell-item-setup-dismiss"),
    ).toHaveFocus();

    await user.keyboard("{Enter}");

    expect(onDismiss).toHaveBeenCalledTimes(1);
    expect(onItemClick).not.toHaveBeenCalled();
  });

  test("an item with no description and no Hide is drawn as it always was", async () => {
    const user: User = userEvent.setup();

    await user.click(drawBell([INCIDENTS]));

    const button: HTMLElement = screen.getByRole("button", {
      name: "incidents title",
    });

    expect(button).toHaveClass("items-center", "bg-red-50", "border");
    expect(
      screen.queryByTestId("notification-bell-item-incidents-description"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("notification-bell-item-incidents-dismiss"),
    ).not.toBeInTheDocument();
  });
});

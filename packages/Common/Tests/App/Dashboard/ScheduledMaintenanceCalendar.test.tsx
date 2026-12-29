/** @timezone UTC */

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Scheduled Maintenance > Events as a calendar (ScheduledMaintenanceCalendar),
 * rendered for real - react-big-calendar included - with the list request
 * answered by hand: what it asks for (the range the grid shows, on top of
 * the page's query), what it draws (each event a link to its page, the
 * states' colours named under the grid), Schedule maintenance on a day to
 * come, the error and its Try again, and an answer that comes back after a
 * newer request was sent being dropped.
 */

const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: unknown): string => {
          return (
            (options as { defaultValue?: string } | undefined)?.defaultValue ??
            key
          );
        },
        i18n: { language: "en" },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      create: (...args: Array<unknown>) => {
        return createMock(...args);
      },
    },
  };
});

import ScheduledMaintenanceCalendar, {
  ComponentProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenanceCalendar";
import { MAINTENANCE_CALENDAR_VIEW_LIMIT } from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/MaintenanceCalendarView";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "../../../Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import Route from "../../../Types/API/Route";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import LessThanOrEqual from "../../../Types/BaseDatabase/LessThanOrEqual";
import Query from "../../../Types/BaseDatabase/Query";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import { CALENDAR_EVENT_TITLE_CLASS_NAME } from "../../../UI/Components/Calendar/CalendarEventTitle";
import {
  CALENDAR_TOOLBAR_LABEL_TEST_ID,
  CALENDAR_TOOLBAR_TEST_ID,
} from "../../../UI/Components/Calendar/CalendarToolbar";
import {
  getSoftEventStyle,
  SOFT_EVENT_CLASS_NAME,
} from "../../../UI/Components/Calendar/CalendarEventTone";
import {
  getPillColors,
  PillColors,
} from "../../../UI/Components/Pill/PillColors";

const PROJECT_ID: ObjectID = new ObjectID(
  "79500000-0000-4000-8000-000000000001",
);

const NOW: Date = new Date("2026-10-15T10:20:00.000Z");

function state(
  name: string,
  color: string,
  order: number,
  flags?: {
    isScheduledState?: boolean;
    isOngoingState?: boolean;
    isEndedState?: boolean;
    isResolvedState?: boolean;
  },
): ScheduledMaintenanceState {
  const model: ScheduledMaintenanceState = new ScheduledMaintenanceState();
  model.id = new ObjectID(`79600000-0000-4000-8000-00000000000${order}`);
  model.name = name;
  model.color = new Color(color);
  model.order = order;
  if (flags?.isScheduledState) {
    model.isScheduledState = true;
  }
  if (flags?.isOngoingState) {
    model.isOngoingState = true;
  }
  if (flags?.isEndedState) {
    model.isEndedState = true;
  }
  if (flags?.isResolvedState) {
    model.isResolvedState = true;
  }
  return model;
}

const STATES: Array<ScheduledMaintenanceState> = [
  state("Scheduled", "#000000", 1, { isScheduledState: true }),
  state("Ongoing", "#ffbf53", 2, { isOngoingState: true }),
  state("Ended", "#4a4a4a", 3, { isEndedState: true }),
  state("Completed", "#2ab57d", 4, { isResolvedState: true }),
];

function maintenance(data: {
  id: string;
  title: string;
  startsAt: string;
  endsAt: string;
  state: ScheduledMaintenanceState;
  isVisibleOnStatusPage?: boolean;
  publishOnStatusPageAt?: Date;
  statusPageNames?: Array<string>;
  monitorNames?: Array<string>;
}): ScheduledMaintenance {
  const model: ScheduledMaintenance = new ScheduledMaintenance();
  model.id = new ObjectID(data.id);
  model.title = data.title;
  model.startsAt = new Date(data.startsAt);
  model.endsAt = new Date(data.endsAt);
  model.currentScheduledMaintenanceState = data.state;
  if (data.isVisibleOnStatusPage !== undefined) {
    model.isVisibleOnStatusPage = data.isVisibleOnStatusPage;
  }
  if (data.publishOnStatusPageAt !== undefined) {
    model.publishOnStatusPageAt = data.publishOnStatusPageAt;
  }
  if (data.statusPageNames) {
    model.statusPages = data.statusPageNames.map(
      (spName: string, index: number): StatusPage => {
        const sp: StatusPage = new StatusPage();
        sp.id = new ObjectID(`79900000-0000-4000-8000-00000000000${index + 1}`);
        sp.name = spName;
        return sp;
      },
    );
  }
  if (data.monitorNames) {
    model.monitors = data.monitorNames.map(
      (monName: string, index: number): Monitor => {
        const mon: Monitor = new Monitor();
        mon.id = new ObjectID(
          `79a00000-0000-4000-8000-00000000000${index + 1}`,
        );
        mon.name = monName;
        return mon;
      },
    );
  }
  return model;
}

const UPGRADE: ScheduledMaintenance = maintenance({
  id: "79700000-0000-4000-8000-000000000001",
  title: "Database upgrade",
  startsAt: "2026-10-20T22:00:00.000Z",
  endsAt: "2026-10-20T23:00:00.000Z",
  state: STATES[0]!,
});

const PATCHING: ScheduledMaintenance = maintenance({
  id: "79700000-0000-4000-8000-000000000002",
  title: "Kernel patching",
  startsAt: "2026-10-15T09:00:00.000Z",
  endsAt: "2026-10-15T12:00:00.000Z",
  state: STATES[1]!,
});

interface Deferred {
  resolve: (events: Array<ScheduledMaintenance>) => void;
  reject: (error: Error) => void;
}

function answer(events: Array<ScheduledMaintenance>): void {
  getListMock.mockImplementation(async () => {
    return { data: events, count: events.length, skip: 0, limit: 500 };
  });
}

// Each request waits until the test answers it.
function holdRequests(): Array<Deferred> {
  const held: Array<Deferred> = [];

  getListMock.mockImplementation(() => {
    return new Promise(
      (
        resolve: (value: unknown) => void,
        reject: (reason: unknown) => void,
      ) => {
        held.push({
          resolve: (events: Array<ScheduledMaintenance>) => {
            resolve({
              data: events,
              count: events.length,
              skip: 0,
              limit: 500,
            });
          },
          reject: reject as (error: Error) => void,
        });
      },
    );
  });

  return held;
}

let navigateSpy: SpyInstance<typeof Navigation.navigate>;
let onSubscribe: Mock<() => void>;

beforeEach(() => {
  getListMock.mockReset();
  createMock.mockReset();
  onSubscribe = jest.fn<() => void>();
  navigateSpy = jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

function props(overrides?: Partial<ComponentProps>): ComponentProps {
  return {
    query: { projectId: PROJECT_ID } as Query<ScheduledMaintenance>,
    states: STATES,
    title: "Maintenance Events",
    description: "Every scheduled maintenance event of this project.",
    buttons: [],
    canCreate: true,
    getEventRoute: (maintenanceId: string) => {
      return new Route(
        `/dashboard/p/scheduled-maintenance-events/${maintenanceId}`,
      );
    },
    getCreateRoute: (startsAt: Date) => {
      return new Route(
        `/dashboard/p/scheduled-maintenance-events/create?startsAt=${startsAt.toISOString()}`,
      );
    },
    onSubscribe: onSubscribe,
    timezone: "UTC",
    now: NOW,
    ...overrides,
  };
}

function renderCalendar(overrides?: Partial<ComponentProps>): {
  rerender: (next?: Partial<ComponentProps>) => void;
} {
  const view: ReturnType<typeof render> = render(
    <MemoryRouter>
      <ScheduledMaintenanceCalendar {...props(overrides)} />
    </MemoryRouter>,
  );

  return {
    rerender: (next?: Partial<ComponentProps>) => {
      view.rerender(
        <MemoryRouter>
          <ScheduledMaintenanceCalendar {...props({ ...overrides, ...next })} />
        </MemoryRouter>,
      );
    },
  };
}

function lastRequest(): Record<string, any> {
  const calls: Array<Array<unknown>> = getListMock.mock.calls as Array<
    Array<unknown>
  >;
  return calls[calls.length - 1]![0] as Record<string, any>;
}

describe("ScheduledMaintenanceCalendar: what it asks for", () => {
  test("the month around today and the days either side, on top of the page's query, earliest first", async () => {
    answer([]);
    renderCalendar();

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalled();
    });

    const request: Record<string, any> = lastRequest();

    expect(request["query"]["projectId"]).toEqual(PROJECT_ID);
    expect(request["query"]["startsAt"]).toBeInstanceOf(LessThanOrEqual);
    expect(
      (request["query"]["startsAt"] as LessThanOrEqual<Date>).value,
    ).toEqual(new Date("2026-11-08T00:00:00.000Z"));
    expect(request["query"]["endsAt"]).toBeInstanceOf(GreaterThanOrEqual);
    expect(
      (request["query"]["endsAt"] as GreaterThanOrEqual<Date>).value,
    ).toEqual(new Date("2026-09-24T00:00:00.000Z"));
    expect(request["limit"]).toBe(MAINTENANCE_CALENDAR_VIEW_LIMIT);
    expect(request["sort"]).toEqual({ startsAt: "ASC" });
    expect(request["select"]["currentScheduledMaintenanceState"]).toEqual({
      _id: true,
      name: true,
      color: true,
    });
    expect(request["select"]["isVisibleOnStatusPage"]).toBe(true);
    expect(request["select"]["publishOnStatusPageAt"]).toBe(true);
    expect(request["select"]["statusPages"]).toEqual({
      _id: true,
      name: true,
    });
    expect(request["select"]["monitors"]).toEqual({
      _id: true,
      name: true,
    });
  });

  test("the next month when the reader moves to it", async () => {
    answer([]);
    renderCalendar();

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(screen.getByRole("button", { name: "Next month" }));

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(2);
    });

    expect(
      (lastRequest()["query"]["endsAt"] as GreaterThanOrEqual<Date>).value,
    ).toEqual(new Date("2026-11-01T00:00:00.000Z"));
  });

  test("again when the filter chips change, and not when the page merely renders", async () => {
    answer([]);
    const view: { rerender: (next?: Partial<ComponentProps>) => void } =
      renderCalendar();

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(1);
    });

    // The page renders again with an equal query: nothing to ask.
    view.rerender({
      query: { projectId: PROJECT_ID } as Query<ScheduledMaintenance>,
    });

    await act(async () => {
      await Promise.resolve();
    });

    expect(getListMock).toHaveBeenCalledTimes(1);

    view.rerender({
      query: {
        projectId: PROJECT_ID,
        title: "upgrade",
      } as Query<ScheduledMaintenance>,
    });

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(2);
    });

    expect(lastRequest()["query"]["title"]).toBe("upgrade");
  });
});

describe("ScheduledMaintenanceCalendar: what it draws", () => {
  test("each event is an actionable button that opens a summary popover instead of navigating away immediately", async () => {
    answer([UPGRADE, PATCHING]);
    renderCalendar();

    const buttons: Array<HTMLElement> = await screen.findAllByTestId(
      "scheduled-maintenance-calendar-event",
    );

    const upgrade: HTMLElement = buttons.find((button: HTMLElement) => {
      return button.textContent === "Database upgrade";
    })!;

    expect(upgrade.tagName).toBe("BUTTON");
    // Its state is a colour and its day a place on the grid: said in words.
    expect(upgrade).toHaveAttribute(
      "aria-label",
      "Database upgrade, Scheduled, Oct 20, 2026, 10:00 PM UTC to Oct 20, 2026, 11:00 PM UTC",
    );

    fireEvent.click(upgrade);

    expect(navigateSpy).not.toHaveBeenCalled();

    const popover: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-popover",
    );
    expect(
      within(popover).getByTestId("maintenance-calendar-popover-title-link"),
    ).toHaveAttribute(
      "href",
      `/dashboard/p/scheduled-maintenance-events/${UPGRADE.id!.toString()}`,
    );
    expect(
      within(popover).getByTestId("maintenance-calendar-popover-state-pill"),
    ).toHaveTextContent("Scheduled");

    fireEvent.click(
      within(popover).getByTestId("maintenance-calendar-popover-open"),
    );

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    expect(navigateSpy.mock.calls[0]![0]!.toString()).toBe(
      `/dashboard/p/scheduled-maintenance-events/${UPGRADE.id!.toString()}`,
    );
  });

  test("in a week too, its title is the calendar's own, and a keyboard stops on an event once", async () => {
    answer([UPGRADE]);
    renderCalendar();

    await screen.findByTestId("scheduled-maintenance-calendar-event");
    // The week of today, the 15th; the upgrade is in the one after it.
    fireEvent.click(screen.getByRole("button", { name: "Week" }));
    fireEvent.click(screen.getByRole("button", { name: "Next week" }));

    const button: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-event",
    );
    const block: HTMLElement = button.closest<HTMLElement>(
      ".rbc-day-slot .rbc-event",
    )!;

    // As many lines as its block has room for (CalendarEventTitle).
    expect(
      button.querySelector(`.${CALENDAR_EVENT_TITLE_CLASS_NAME}`),
    ).toHaveTextContent("Database upgrade");
    expect(within(block).getAllByRole("button")).toEqual([button]);
    expect(block).toHaveAttribute("tabindex", "-1");
    expect(block).not.toHaveAttribute("role");
  });

  test("a click on a block (outside its button) opens the event popover too", async () => {
    answer([UPGRADE]);
    renderCalendar();

    const button: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-event",
    );

    fireEvent.click(button.closest(".rbc-event") as HTMLElement);

    expect(navigateSpy).not.toHaveBeenCalled();
    expect(
      await screen.findByTestId("scheduled-maintenance-calendar-popover"),
    ).toHaveTextContent("Database upgrade");
  });

  test("popover displays Status Page reach badge (visible, scheduled to publish, hidden) and affected monitors summary (issue #11994)", async () => {
    const visibleEvent: ScheduledMaintenance = maintenance({
      id: "79700000-0000-4000-8000-000000000011",
      title: "Public API upgrade",
      startsAt: "2026-10-18T10:00:00.000Z",
      endsAt: "2026-10-18T12:00:00.000Z",
      state: STATES[0]!,
      isVisibleOnStatusPage: true,
      statusPageNames: ["External Status", "Enterprise Status"],
      monitorNames: ["API Gateway", "Auth Service", "Billing Worker"],
    });
    const scheduledPublishEvent: ScheduledMaintenance = maintenance({
      id: "79700000-0000-4000-8000-000000000012",
      title: "Deferred publish work",
      startsAt: "2026-10-22T10:00:00.000Z",
      endsAt: "2026-10-22T12:00:00.000Z",
      state: STATES[0]!,
      isVisibleOnStatusPage: true,
      publishOnStatusPageAt: new Date("2026-10-20T09:00:00.000Z"),
      statusPageNames: ["External Status"],
    });
    const hiddenEvent: ScheduledMaintenance = maintenance({
      id: "79700000-0000-4000-8000-000000000013",
      title: "Internal DB vacuum",
      startsAt: "2026-10-24T10:00:00.000Z",
      endsAt: "2026-10-24T12:00:00.000Z",
      state: STATES[0]!,
      isVisibleOnStatusPage: false,
      statusPageNames: ["External Status"],
    });

    answer([visibleEvent, scheduledPublishEvent, hiddenEvent]);
    renderCalendar();

    const eventButtons: Array<HTMLElement> = await screen.findAllByTestId(
      "scheduled-maintenance-calendar-event",
    );

    fireEvent.click(
      eventButtons.find((el: HTMLElement) => {
        return el.textContent === "Public API upgrade";
      })!,
    );
    let popover: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-popover",
    );
    expect(
      within(popover).getByTestId("maintenance-calendar-popover-reach-pill"),
    ).toHaveTextContent("Visible on 2 status pages");
    expect(
      within(popover).getByTestId("maintenance-calendar-popover-monitors"),
    ).toHaveTextContent("3 monitors affected");
    expect(
      within(popover).getByTestId("maintenance-calendar-popover-monitors"),
    ).toHaveTextContent("API Gateway, Auth Service +1 more");

    fireEvent.click(
      screen
        .getAllByTestId("scheduled-maintenance-calendar-event")
        .find((el: HTMLElement) => {
          return el.textContent === "Deferred publish work";
        })!,
    );
    popover = await screen.findByTestId(
      "scheduled-maintenance-calendar-popover",
    );
    expect(
      within(popover).getByTestId("maintenance-calendar-popover-reach-pill"),
    ).toHaveTextContent("Scheduled to publish");

    fireEvent.click(
      screen
        .getAllByTestId("scheduled-maintenance-calendar-event")
        .find((el: HTMLElement) => {
          return el.textContent === "Internal DB vacuum";
        })!,
    );
    popover = await screen.findByTestId(
      "scheduled-maintenance-calendar-popover",
    );
    expect(
      within(popover).getByTestId("maintenance-calendar-popover-reach-pill"),
    ).toHaveTextContent("Not on a status page");
  });

  test("popover offers quick Mark as Ongoing and Mark as Ended actions when permitted and refreshes calendar on save", async () => {
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectOwner]);
    jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue({
      globalPermissions: [Permission.ProjectOwner],
    } as any);
    createMock.mockResolvedValue({});

    answer([UPGRADE, PATCHING]);
    renderCalendar();

    const eventButtons: Array<HTMLElement> = await screen.findAllByTestId(
      "scheduled-maintenance-calendar-event",
    );

    // Scheduled event shows both Mark as Ongoing and Mark as Ended.
    fireEvent.click(
      eventButtons.find((el: HTMLElement) => {
        return el.textContent === "Database upgrade";
      })!,
    );

    const popover: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-popover",
    );
    const markOngoingBtn: HTMLElement = within(popover).getByTestId(
      "maintenance-calendar-popover-mark-ongoing",
    );
    expect(markOngoingBtn).toHaveTextContent("Mark as Ongoing");
    expect(
      within(popover).getByTestId("maintenance-calendar-popover-mark-ended"),
    ).toHaveTextContent("Mark as Ended");

    const listCallsBefore: number = getListMock.mock.calls.length;
    fireEvent.click(markOngoingBtn);

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    });
    const createdArg: {
      model: ScheduledMaintenanceStateTimeline;
      modelType: unknown;
    } = createMock.mock.calls[0]![0] as {
      model: ScheduledMaintenanceStateTimeline;
      modelType: unknown;
    };
    expect(createdArg.modelType).toBe(ScheduledMaintenanceStateTimeline);
    expect(createdArg.model.scheduledMaintenanceId?.toString()).toBe(
      UPGRADE.id!.toString(),
    );
    expect(createdArg.model.scheduledMaintenanceStateId?.toString()).toBe(
      STATES[1]!.id!.toString(),
    );

    await waitFor(() => {
      expect(getListMock.mock.calls.length).toBeGreaterThan(listCallsBefore);
    });

    // Ongoing event shows Mark as Ended, NOT Mark as Ongoing.
    fireEvent.click(
      (
        await screen.findAllByTestId("scheduled-maintenance-calendar-event")
      ).find((el: HTMLElement) => {
        return el.textContent === "Kernel patching";
      })!,
    );
    const ongoingPopover: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-popover",
    );
    expect(
      within(ongoingPopover).queryByTestId(
        "maintenance-calendar-popover-mark-ongoing",
      ),
    ).not.toBeInTheDocument();
    expect(
      within(ongoingPopover).getByTestId(
        "maintenance-calendar-popover-mark-ended",
      ),
    ).toHaveTextContent("Mark as Ended");
  });

  test("names the project's states by their colours under the grid", async () => {
    answer([UPGRADE]);
    renderCalendar();

    const legend: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-legend",
    );

    expect(
      within(legend)
        .getAllByRole("listitem")
        .map((item: HTMLElement) => {
          return item.textContent;
        }),
    ).toEqual(["Scheduled", "Ongoing", "Ended", "Completed"]);

    /*
     * Each dot is the pill's dot of its state - the colour a block's stripe
     * is drawn in - and carries the attribute Theme.css swaps the dark
     * theme's shade in by, so a black state's dot shows on a dark card.
     */
    const dots: Array<Element> = Array.from(
      legend.querySelectorAll(".oneuptime-calendar-legend-dot"),
    );

    expect(dots).toHaveLength(4);

    for (const [index, dot] of dots.entries()) {
      const colors: PillColors = getPillColors(
        STATES[index]!.color!.toString(),
      );
      const probe: HTMLSpanElement = document.createElement("span");

      probe.style.backgroundColor = colors.light.dotColor;

      expect(dot).toHaveAttribute("data-ou-pill-dot");
      expect((dot as HTMLElement).style.backgroundColor).toBe(
        probe.style.backgroundColor,
      );
      expect(
        (dot as HTMLElement).style.getPropertyValue("--ou-pill-dark-dot"),
      ).toBe(colors.dark.dotColor);
    }
  });

  test("draws each event soft: a pale wash of its state's colour, with a stripe of it, as the list's state pills", async () => {
    answer([UPGRADE]);
    renderCalendar();

    const link: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-event",
    );
    const block: HTMLElement = link.closest(".rbc-event") as HTMLElement;

    expect(block).toHaveClass(SOFT_EVENT_CLASS_NAME);

    // Scheduled is black: the block is not.
    expect(block.style.backgroundColor).not.toBe("rgb(0, 0, 0)");

    const probe: HTMLDivElement = document.createElement("div");

    probe.style.backgroundColor = String(
      getSoftEventStyle("#000000").backgroundColor,
    );

    expect(block.style.backgroundColor).toBe(probe.style.backgroundColor);
    expect(block.style.boxShadow).toContain("inset 3px 0 0");
  });

  test("with nothing in the period, says so instead of the colours", async () => {
    answer([]);
    renderCalendar();

    expect(
      await screen.findByTestId("scheduled-maintenance-calendar-empty"),
    ).toHaveTextContent("No scheduled maintenance in this period.");
    expect(
      screen.queryByTestId("scheduled-maintenance-calendar-legend"),
    ).not.toBeInTheDocument();
  });

  test("says when it shows only the first events of a busy period", async () => {
    const many: Array<ScheduledMaintenance> = [];

    for (
      let index: number = 0;
      index < MAINTENANCE_CALENDAR_VIEW_LIMIT;
      index++
    ) {
      many.push(
        maintenance({
          id: `79800000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
          title: `Window ${index}`,
          startsAt: "2026-10-20T22:00:00.000Z",
          endsAt: "2026-10-20T23:00:00.000Z",
          state: STATES[0]!,
        }),
      );
    }

    answer(many);
    renderCalendar();

    expect(
      await screen.findByTestId("scheduled-maintenance-calendar-truncated"),
    ).toHaveTextContent(
      `Showing the first ${MAINTENANCE_CALENDAR_VIEW_LIMIT} events in this period.`,
    );
  });

  test("Subscribe to calendar opens the team's link", async () => {
    answer([]);
    renderCalendar();

    fireEvent.click(
      await screen.findByTestId("scheduled-maintenance-calendar-subscribe"),
    );

    expect(onSubscribe).toHaveBeenCalledTimes(1);
  });
});

describe("ScheduledMaintenanceCalendar: schedule maintenance on a day", () => {
  test("each day still to come has it, for whoever may create events; days that are over do not", async () => {
    answer([]);
    renderCalendar();

    const buttons: Array<HTMLElement> = await screen.findAllByTestId(
      "scheduled-maintenance-calendar-add",
    );

    // 15 October (today) to 31 October.
    expect(buttons).toHaveLength(17);
    expect(buttons[0]).toHaveAttribute(
      "aria-label",
      expect.stringContaining("Schedule maintenance on"),
    );
  });

  test("opens the create form with Starts At on that day, at the hour the form would pick", async () => {
    answer([]);
    renderCalendar();

    const buttons: Array<HTMLElement> = await screen.findAllByTestId(
      "scheduled-maintenance-calendar-add",
    );

    // The sixth day to come: 20 October.
    fireEvent.click(buttons[5]!);

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    expect(navigateSpy.mock.calls[0]![0]!.toString()).toBe(
      "/dashboard/p/scheduled-maintenance-events/create?startsAt=2026-10-20T11:00:00.000Z",
    );
  });

  test("a reader who may not create events gets none", async () => {
    answer([]);
    renderCalendar({ canCreate: false });

    await screen.findByTestId("scheduled-maintenance-calendar-empty");

    expect(
      screen.queryByTestId("scheduled-maintenance-calendar-add"),
    ).not.toBeInTheDocument();
  });
});

describe("ScheduledMaintenanceCalendar: errors and slow answers", () => {
  test("a request that fails says so, and Try again asks again", async () => {
    // The first request fails; every one after it is answered.
    answer([UPGRADE]);
    getListMock.mockImplementationOnce(async () => {
      throw new Error("The server is not answering.");
    });

    renderCalendar();

    const alert: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-error",
    );

    expect(alert).toHaveTextContent("Could not load the events.");

    fireEvent.click(within(alert).getByText("Try again"));

    expect(
      await screen.findByTestId("scheduled-maintenance-calendar-event"),
    ).toHaveTextContent("Database upgrade");
    expect(
      screen.queryByTestId("scheduled-maintenance-calendar-error"),
    ).not.toBeInTheDocument();
  });

  test("an answer that comes back after a newer request was sent is dropped", async () => {
    const held: Array<Deferred> = holdRequests();

    renderCalendar();

    await waitFor(() => {
      expect(held).toHaveLength(1);
    });

    // The reader moves on before October is answered.
    fireEvent.click(screen.getByRole("button", { name: "Next month" }));

    await waitFor(() => {
      expect(held).toHaveLength(2);
    });

    await act(async () => {
      held[1]!.resolve([]);
    });

    await act(async () => {
      held[0]!.resolve([UPGRADE]);
    });

    expect(
      screen.queryByTestId("scheduled-maintenance-calendar-event"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("scheduled-maintenance-calendar-empty"),
    ).toBeInTheDocument();
  });

  test("says it is loading while a request is under way, beside the period's name", async () => {
    holdRequests();
    renderCalendar();

    const loading: HTMLElement = await screen.findByTestId(
      "scheduled-maintenance-calendar-loading",
    );

    expect(loading).toHaveTextContent("Loading events...");
    expect(loading).toHaveAttribute("role", "status");

    /*
     * In the toolbar, after the month's name - where the reader who just
     * moved to the month looks - not floating over the grid's day names.
     */
    const toolbar: HTMLElement = screen.getByTestId(CALENDAR_TOOLBAR_TEST_ID);

    expect(toolbar).toContainElement(loading);
    expect(
      within(toolbar).getByTestId(CALENDAR_TOOLBAR_LABEL_TEST_ID),
    ).toHaveTextContent("October 2026");
  });

  test("the toolbar says nothing once the period's events are in", async () => {
    answer([UPGRADE]);
    renderCalendar();

    await screen.findByTestId("scheduled-maintenance-calendar-event");

    expect(
      screen.queryByTestId("scheduled-maintenance-calendar-loading"),
    ).not.toBeInTheDocument();
  });
});

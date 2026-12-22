/** @timezone UTC */

import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { isVisibleAtWidth } from "../../ResponsiveVisibility";
import { getJestSpyOn } from "../../Spy";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Probe from "../../../Models/DatabaseModels/Probe";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast from "../../../UI/Utils/Toast";
import { HERO_ICON_BUTTON_CLASS_NAME } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorOverviewHeroButton";
import MonitorOverviewActions, {
  ComponentProps,
  getLoadedAtText,
  MONITOR_OVERVIEW_ACTIONS_TEST_ID,
  MONITOR_OVERVIEW_REFRESH_ANNOUNCEMENT_TEST_ID,
  MONITOR_OVERVIEW_REFRESH_TEST_ID,
  MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID,
  MONITOR_OVERVIEW_TEST_MONITOR_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorOverviewActions";
import {
  MONITOR_DECLARE_INCIDENT_ACTION_TEST_ID,
  MONITOR_EDIT_CRITERIA_ACTION_TEST_ID,
  MONITOR_PAUSE_ACTION_TEST_ID,
  MONITOR_RESUME_ACTION_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorQuickActionsMenu";
import { MONITOR_OVERVIEW_REFRESH_INTERVAL_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/useMonitorOverviewData";

/*
 * The top right of the monitor overview's hero. "Can you please improve the
 * refresh button as well? Make it a lot nicer and easier for people to
 * understand."
 *
 * Refresh only reads the page again - it runs no check - so it is an icon
 * button beside the ⋯, whose tooltip says what it does and that the page
 * refreshes itself every minute, with the clock time the data on screen is
 * from beside it. A press is confirmed to a screen reader; a failure is the
 * hero's alert's to announce. Tippy is stubbed to record what each tooltip
 * was asked to say: jsdom shows none of them.
 */

interface TippyProps {
  content?: ReactElement;
  children?: ReactElement;
}

const tippyCalls: Array<TippyProps> = [];

jest.mock("@tippyjs/react", () => {
  return {
    __esModule: true,
    default: (props: TippyProps): ReactElement | null => {
      tippyCalls.push(props);
      return props.children || null;
    },
  };
});

const NOW: Date = new Date("2026-09-21T12:00:00.000Z");
const MONITOR_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

const secondsAgo: (seconds: number) => Date = (seconds: number): Date => {
  return new Date(NOW.getTime() - seconds * 1000);
};

let prefers12Hour: boolean = false;

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  prefers12Hour = false;
  tippyCalls.length = 0;

  getJestSpyOn(OneUptimeDate, "getUserPrefers12HourFormat").mockImplementation(
    (): boolean => {
      return prefers12Hour;
    },
  );

  // The ⋯'s own read and gate (MonitorChangeStatusMenu has its own suite).
  getJestSpyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
  getJestSpyOn(PermissionGate, "checkColumnUpdate").mockReturnValue({
    isAllowed: true,
  });
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID("22222222-2222-4222-8222-222222222222"),
  );
  getJestSpyOn(Toast, "success").mockImplementation((): string => {
    return "";
  });
  getJestSpyOn(Toast, "error").mockImplementation((): string => {
    return "";
  });
  getJestSpyOn(ModelAPI, "getList").mockImplementation(
    async (): Promise<unknown> => {
      return { data: [], count: 0, skip: 0, limit: 10 };
    },
  );
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

function propsWith(overrides?: Partial<ComponentProps>): ComponentProps {
  return {
    monitorId: MONITOR_ID,
    isRefreshing: false,
    refreshError: "",
    lastLoadedAt: secondsAgo(30),
    onRefresh: (): void => {},
    moreActions: [],
    ...overrides,
  };
}

function renderActions(overrides?: Partial<ComponentProps>): RenderResult {
  return render(<MonitorOverviewActions {...propsWith(overrides)} />);
}

function refreshButton(): HTMLElement {
  return screen.getByTestId(MONITOR_OVERVIEW_REFRESH_TEST_ID);
}

function refreshIcon(): Element {
  return refreshButton().querySelector("svg")!;
}

function announcement(): HTMLElement {
  return screen.getByTestId(MONITOR_OVERVIEW_REFRESH_ANNOUNCEMENT_TEST_ID);
}

// The text a recorded tooltip was asked to show.
function tooltipTexts(): Array<string> {
  return tippyCalls.map((call: TippyProps): string => {
    const content: ReactElement | undefined = call.content;
    return String(
      (content?.props as { children?: unknown } | undefined)?.children ?? "",
    );
  });
}

describe("Refresh", () => {
  test("is an icon button named Refresh, drawn like the ⋯ it sits beside", () => {
    renderActions();

    const button: HTMLElement = screen.getByRole("button", { name: "Refresh" });

    expect(button).toBe(refreshButton());
    expect(button.tagName).toBe("BUTTON");
    expect(button).toHaveAttribute("type", "button");
    // No label but its name: the icon says it, the tooltip explains it.
    expect(button.textContent).toBe("");
    expect(refreshIcon()).not.toBeNull();

    for (const token of HERO_ICON_BUTTON_CLASS_NAME.split(" ")) {
      expect(button).toHaveClass(token);
    }
  });

  test("its tooltip says what it does, and that the page refreshes itself every minute", () => {
    renderActions();

    expect(tooltipTexts()).toContain(
      "Refresh now. This page also refreshes every minute.",
    );
    // What the tooltip promises is the page's own poll.
    expect(MONITOR_OVERVIEW_REFRESH_INTERVAL_MS).toBe(60 * 1000);
  });

  test("a press reads the page again, once", () => {
    const onRefresh: MockFunction = getJestMockFunction();
    renderActions({ onRefresh });

    fireEvent.click(refreshButton());

    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  test("while a read is out the icon spins, presses do nothing, and the focus stays on it", () => {
    const onRefresh: MockFunction = getJestMockFunction();
    const view: RenderResult = renderActions({ onRefresh });

    refreshButton().focus();
    expect(document.activeElement).toBe(refreshButton());

    view.rerender(
      <MonitorOverviewActions
        {...propsWith({ onRefresh, isRefreshing: true })}
      />,
    );

    const button: HTMLElement = refreshButton();

    expect(button).toHaveAttribute("aria-disabled", "true");
    // aria-disabled, not disabled: a disabled button would drop the focus.
    expect(button).not.toBeDisabled();
    expect(document.activeElement).toBe(button);
    expect(button).toHaveClass("cursor-progress");
    expect(refreshIcon()).toHaveClass(
      "animate-spin",
      "motion-reduce:animate-none",
    );

    fireEvent.click(button);
    expect(onRefresh).not.toHaveBeenCalled();
  });

  test("idle, the icon holds still and the button can be pressed", () => {
    renderActions();

    expect(refreshButton()).toHaveAttribute("aria-disabled", "false");
    expect(refreshButton()).toHaveClass("cursor-pointer");
    expect(refreshIcon()).not.toHaveClass("animate-spin");
  });
});

describe("when the data on screen is from", () => {
  test("is the clock time it was read, machine readable, with the full date and time on hover", () => {
    renderActions({ lastLoadedAt: secondsAgo(30) });

    const caption: HTMLElement = screen.getByTestId(
      MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID,
    );

    expect(caption).toHaveTextContent("Refreshed at 11:59");

    const time: HTMLElement = caption.querySelector("time")!;
    expect(time).toHaveAttribute("dateTime", secondsAgo(30).toISOString());
    expect(time).toHaveAttribute(
      "title",
      OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(secondsAgo(30)),
    );
  });

  test("in the reader's 12-hour clock when they use one", () => {
    prefers12Hour = true;

    renderActions({ lastLoadedAt: secondsAgo(30) });

    expect(
      screen.getByTestId(MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID),
    ).toHaveTextContent("Refreshed at 11:59 AM");
  });

  test("a read from an earlier day names the day as well", () => {
    renderActions({ lastLoadedAt: new Date("2026-09-20T23:58:00.000Z") });

    expect(
      screen.getByTestId(MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID),
    ).toHaveTextContent("Refreshed at Sep 20, 23:58");
  });

  test("holds still between reads: no relative time ticking beside the buttons", () => {
    renderActions({ lastLoadedAt: secondsAgo(30) });

    const before: string =
      screen.getByTestId(MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID).textContent ||
      "";

    act(() => {
      jest.advanceTimersByTime(10 * 60 * 1000);
    });

    expect(
      screen.getByTestId(MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID).textContent,
    ).toBe(before);
  });

  test("moves on with every read", () => {
    const view: RenderResult = renderActions({ lastLoadedAt: secondsAgo(30) });

    view.rerender(
      <MonitorOverviewActions
        {...propsWith({ lastLoadedAt: new Date("2026-09-21T12:01:05.000Z") })}
      />,
    );

    expect(
      screen.getByTestId(MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID),
    ).toHaveTextContent("Refreshed at 12:01");
  });

  test("says nothing before the first read", () => {
    renderActions({ lastLoadedAt: null });

    expect(
      screen.queryByTestId(MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID),
    ).toBeNull();
    expect(refreshButton()).toBeInTheDocument();
  });

  test("shows from xl up only, leaving the hero's text its room below it", () => {
    renderActions();

    const caption: HTMLElement = screen.getByTestId(
      MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID,
    );

    /*
     * The actions' column is as wide as its widest line: with the time in
     * it at lg (1024px beside the side menu), a manual monitor's text was
     * squeezed into a third of the hero.
     */
    expect(caption).toHaveClass(
      "max-xl:hidden",
      "xl:inline",
      "whitespace-nowrap",
    );
    expect(caption).not.toHaveClass("max-lg:hidden");
    expect(caption).not.toHaveClass("lg:inline");
    // Hidden with a max- variant, so a foreign .hidden rule cannot pin it shut.
    expect(caption).not.toHaveClass("hidden");

    for (const width of [375, 640, 768, 1024, 1279]) {
      expect({ width, isVisible: isVisibleAtWidth(caption, width) }).toEqual({
        width,
        isVisible: false,
      });
    }

    for (const width of [1280, 1440, 1917]) {
      for (const withForeignHiddenRule of [false, true]) {
        expect({
          width,
          withForeignHiddenRule,
          isVisible: isVisibleAtWidth(caption, width, {
            withForeignHiddenRule,
          }),
        }).toEqual({ width, withForeignHiddenRule, isVisible: true });
      }
    }
  });

  test("the loaded-at text is today's clock time, or the day and time of an earlier day", () => {
    expect(getLoadedAtText(secondsAgo(30))).toBe("11:59");
    expect(getLoadedAtText(new Date("2026-09-20T23:58:00.000Z"))).toBe(
      "Sep 20, 23:58",
    );

    prefers12Hour = true;
    expect(getLoadedAtText(secondsAgo(3600))).toBe("11:00 AM");
  });
});

describe("telling a screen reader", () => {
  test("is a polite status region, out of sight", () => {
    renderActions();

    expect(announcement()).toHaveAttribute("role", "status");
    expect(announcement()).toHaveClass("sr-only");
    expect(announcement()).toBeEmptyDOMElement();
  });

  test("a pressed Refresh says when it is done", () => {
    const view: RenderResult = renderActions();

    fireEvent.click(refreshButton());
    view.rerender(
      <MonitorOverviewActions {...propsWith({ isRefreshing: true })} />,
    );
    expect(announcement()).toBeEmptyDOMElement();

    view.rerender(
      <MonitorOverviewActions
        {...propsWith({ isRefreshing: false, lastLoadedAt: NOW })}
      />,
    );
    expect(announcement()).toHaveTextContent("Monitor refreshed.");
  });

  test("the page's own every-minute refresh says nothing", () => {
    const view: RenderResult = renderActions();

    view.rerender(
      <MonitorOverviewActions {...propsWith({ isRefreshing: true })} />,
    );
    view.rerender(
      <MonitorOverviewActions {...propsWith({ isRefreshing: false })} />,
    );

    expect(announcement()).toBeEmptyDOMElement();
  });

  test("a failed Refresh is left to the hero's alert", () => {
    const view: RenderResult = renderActions();

    fireEvent.click(refreshButton());
    view.rerender(
      <MonitorOverviewActions {...propsWith({ isRefreshing: true })} />,
    );
    view.rerender(
      <MonitorOverviewActions
        {...propsWith({ isRefreshing: false, refreshError: "Network error." })}
      />,
    );

    expect(announcement()).toBeEmptyDOMElement();
  });

  test("each press is spoken: the region is emptied when the next one starts", () => {
    const view: RenderResult = renderActions();

    for (let press: number = 0; press < 2; press++) {
      fireEvent.click(refreshButton());
      expect(announcement()).toBeEmptyDOMElement();

      view.rerender(
        <MonitorOverviewActions {...propsWith({ isRefreshing: true })} />,
      );
      view.rerender(
        <MonitorOverviewActions {...propsWith({ isRefreshing: false })} />,
      );
      expect(announcement()).toHaveTextContent("Monitor refreshed.");
    }
  });

  test("a poll after a press is not taken for it", () => {
    const view: RenderResult = renderActions();

    // The press's read lands...
    fireEvent.click(refreshButton());
    view.rerender(
      <MonitorOverviewActions {...propsWith({ isRefreshing: true })} />,
    );
    view.rerender(
      <MonitorOverviewActions {...propsWith({ isRefreshing: false })} />,
    );

    // ...and the next poll lands after a failure: nothing new is said.
    view.rerender(
      <MonitorOverviewActions
        {...propsWith({ isRefreshing: true, refreshError: "" })}
      />,
    );
    view.rerender(
      <MonitorOverviewActions
        {...propsWith({ isRefreshing: false, refreshError: "Timed out." })}
      />,
    );

    expect(announcement()).toHaveTextContent("Monitor refreshed.");
  });
});

describe("the group", () => {
  test("holds the time, Refresh and the ⋯, in that order, named Monitor actions", async () => {
    renderActions({ moreActions: ["changeStatus"] });
    await act(async () => {
      await Promise.resolve();
    });

    const group: HTMLElement = screen.getByRole("group", {
      name: "Monitor actions",
    });

    expect(group).toHaveAttribute(
      "data-testid",
      MONITOR_OVERVIEW_ACTIONS_TEST_ID,
    );

    const order: Array<string> = Array.from(
      group.querySelectorAll("[data-testid]"),
    )
      .map((element: Element): string => {
        return element.getAttribute("data-testid") || "";
      })
      .filter((testId: string): boolean => {
        return [
          MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID,
          MONITOR_OVERVIEW_REFRESH_TEST_ID,
          "monitor-overview-more-actions",
        ].includes(testId);
      });

    expect(order).toEqual([
      MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID,
      MONITOR_OVERVIEW_REFRESH_TEST_ID,
      "monitor-overview-more-actions",
    ]);
    expect(
      within(group).getByRole("button", { name: "More actions" }),
    ).toBeInTheDocument();
  });

  test("has no ⋯ when the monitor has nothing for it", () => {
    renderActions({ moreActions: [] });

    expect(screen.queryByRole("button", { name: "More actions" })).toBeNull();
    expect(screen.getByRole("button", { name: "Refresh" })).toBeInTheDocument();
  });

  test("keeps its buttons in one row at the right, as tall as the badges' line", () => {
    renderActions();

    expect(screen.getByTestId(MONITOR_OVERVIEW_ACTIONS_TEST_ID)).toHaveClass(
      "flex",
      "items-center",
      "justify-end",
      "gap-2",
      "-my-1.5",
    );
  });
});

describe("in German", () => {
  const german: i18n = createInstance();

  // The Dashboard's own German file, so a missing translation fails here.
  const GERMAN: JSONObject = JSON.parse(
    fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "..",
        "..",
        "App",
        "FeatureSet",
        "Dashboard",
        "src",
        "Locales",
        "de.json",
      ),
      "utf8",
    ),
  ) as JSONObject;

  function inGerman(key: string): string {
    const value: unknown = GERMAN[key];

    if (typeof value !== "string" || value === key) {
      throw new Error(`"${key}" has no German translation.`);
    }

    return value;
  }

  beforeAll(async () => {
    await german.init({
      lng: "de",
      resources: { de: { translation: GERMAN } },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });
  });

  function renderGerman(overrides?: Partial<ComponentProps>): RenderResult {
    return render(
      <I18nextProvider i18n={german}>
        <MonitorOverviewActions {...propsWith(overrides)} />
      </I18nextProvider>,
    );
  }

  test("names the group, Refresh and its tooltip in German", () => {
    renderGerman();

    expect(
      screen.getByRole("group", { name: inGerman("Monitor actions") }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: inGerman("Refresh") }),
    ).toBeInTheDocument();
    expect(tooltipTexts()).toContain(
      inGerman("Refresh now. This page also refreshes every minute."),
    );
  });

  test("says when the data is from in German", () => {
    renderGerman({ lastLoadedAt: secondsAgo(30) });

    expect(
      screen.getByTestId(MONITOR_OVERVIEW_REFRESHED_AT_TEST_ID),
    ).toHaveTextContent(
      inGerman("Refreshed at {{time}}").replace("{{time}}", "11:59"),
    );
  });

  test("confirms a press in German", () => {
    const view: RenderResult = renderGerman();

    fireEvent.click(refreshButton());
    view.rerender(
      <I18nextProvider i18n={german}>
        <MonitorOverviewActions {...propsWith({ isRefreshing: true })} />
      </I18nextProvider>,
    );
    view.rerender(
      <I18nextProvider i18n={german}>
        <MonitorOverviewActions {...propsWith({ isRefreshing: false })} />
      </I18nextProvider>,
    );

    expect(announcement()).toHaveTextContent(inGerman("Monitor refreshed."));
  });
});

describe("Hero Test Monitor CTA and automated quick actions (#11993)", () => {
  function sampleSteps(): MonitorSteps {
    const monitorSteps: MonitorSteps = new MonitorSteps();
    monitorSteps.data = { monitorStepsInstanceArray: [new MonitorStep()] };
    return monitorSteps;
  }

  function sampleProbe(): Probe {
    return Object.assign(new Probe(), {
      _id: "44444444-4444-4444-8444-444444444444",
      name: "US-East Probe",
    });
  }

  test("shows Test Monitor button in the hero for probeable monitors with probes, and hides it for Manual or non-probeable monitors", () => {
    const view: RenderResult = renderActions({
      monitorType: MonitorType.API,
      monitorSteps: sampleSteps(),
      probes: [sampleProbe()],
      disabledProbeIds: [],
      probeLoadError: "",
      moreActions: ["pauseMonitoring", "declareIncident", "editCriteria"],
    });

    expect(
      screen.getByTestId(MONITOR_OVERVIEW_TEST_MONITOR_TEST_ID),
    ).toBeInTheDocument();

    // Non-probeable (Logs): no Test Monitor CTA.
    view.rerender(
      <MonitorOverviewActions
        {...propsWith({
          monitorType: MonitorType.Logs,
          monitorSteps: sampleSteps(),
          probes: [sampleProbe()],
          disabledProbeIds: [],
          probeLoadError: "",
          moreActions: ["pauseMonitoring", "declareIncident", "editCriteria"],
        })}
      />,
    );

    expect(
      screen.queryByTestId(MONITOR_OVERVIEW_TEST_MONITOR_TEST_ID),
    ).toBeNull();

    // Manual: no Test Monitor CTA.
    view.rerender(
      <MonitorOverviewActions
        {...propsWith({
          monitorType: MonitorType.Manual,
          moreActions: ["changeStatus"],
        })}
      />,
    );

    expect(
      screen.queryByTestId(MONITOR_OVERVIEW_TEST_MONITOR_TEST_ID),
    ).toBeNull();
  });

  test("Pause Monitoring asks for confirmation, writes disableActiveMonitoring=true, and notifies onStatusChanged", async () => {
    const updateSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      ModelAPI,
      "updateById",
    ).mockResolvedValue(undefined as never);
    const onStatusChanged: MockFunction = getJestMockFunction();

    renderActions({
      monitorType: MonitorType.API,
      moreActions: ["pauseMonitoring", "declareIncident", "editCriteria"],
      onStatusChanged,
    });

    fireEvent.click(screen.getByRole("button", { name: "More actions" }));
    fireEvent.click(screen.getByTestId(MONITOR_PAUSE_ACTION_TEST_ID));

    // Confirmation modal appears before any write happens.
    expect(updateSpy).not.toHaveBeenCalled();
    expect(screen.getByText("Turn monitoring off?")).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: "Turn monitoring off" }),
      );
      await Promise.resolve();
    });

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith({
      modelType: Monitor,
      id: expect.any(ObjectID),
      data: {
        disableActiveMonitoring: true,
      },
    });
    expect(onStatusChanged).toHaveBeenCalledTimes(1);
  });

  test("Resume Monitoring immediately writes disableActiveMonitoring=false and notifies onStatusChanged", async () => {
    const updateSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      ModelAPI,
      "updateById",
    ).mockResolvedValue(undefined as never);
    const onStatusChanged: MockFunction = getJestMockFunction();

    renderActions({
      monitorType: MonitorType.API,
      moreActions: ["resumeMonitoring", "declareIncident", "editCriteria"],
      onStatusChanged,
    });

    fireEvent.click(screen.getByRole("button", { name: "More actions" }));

    await act(async () => {
      fireEvent.click(screen.getByTestId(MONITOR_RESUME_ACTION_TEST_ID));
      await Promise.resolve();
    });

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith({
      modelType: Monitor,
      id: expect.any(ObjectID),
      data: {
        disableActiveMonitoring: false,
      },
    });
    expect(onStatusChanged).toHaveBeenCalledTimes(1);
  });

  test("Declare Incident navigates to the incident create page pre-filled with monitorId, and Edit Criteria opens Criteria settings", () => {
    const navigateSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      Navigation,
      "navigate",
    ).mockImplementation(() => {});

    renderActions({
      monitorType: MonitorType.API,
      moreActions: ["pauseMonitoring", "declareIncident", "editCriteria"],
    });

    fireEvent.click(screen.getByRole("button", { name: "More actions" }));
    fireEvent.click(
      screen.getByTestId(MONITOR_DECLARE_INCIDENT_ACTION_TEST_ID),
    );

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    const incidentRoute: string = String(navigateSpy.mock.calls[0]![0]);
    expect(incidentRoute).toContain("/incidents/create");
    expect(incidentRoute).toContain(`monitorId=${MONITOR_ID.toString()}`);

    fireEvent.click(screen.getByRole("button", { name: "More actions" }));
    fireEvent.click(screen.getByTestId(MONITOR_EDIT_CRITERIA_ACTION_TEST_ID));

    expect(navigateSpy).toHaveBeenCalledTimes(2);
    const criteriaRoute: string = String(navigateSpy.mock.calls[1]![0]);
    expect(criteriaRoute).toContain(MONITOR_ID.toString());
    expect(criteriaRoute).toContain("criteria");
  });

  test("locks Pause Monitoring and Declare Incident when permissions are denied", () => {
    getJestSpyOn(PermissionGate, "checkColumnUpdate").mockReturnValue({
      isAllowed: false,
      disabledReason: "Missing edit monitor permission.",
    });
    getJestSpyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: "Missing create incident permission.",
    });

    renderActions({
      monitorType: MonitorType.API,
      moreActions: ["pauseMonitoring", "declareIncident", "editCriteria"],
    });

    fireEvent.click(screen.getByRole("button", { name: "More actions" }));

    expect(screen.getByTestId(MONITOR_PAUSE_ACTION_TEST_ID)).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    expect(
      screen.getByTestId(MONITOR_DECLARE_INCIDENT_ACTION_TEST_ID),
    ).toHaveAttribute("aria-disabled", "true");
    expect(
      screen.getByTestId(MONITOR_EDIT_CRITERIA_ACTION_TEST_ID),
    ).not.toHaveAttribute("aria-disabled", "true");
  });
});

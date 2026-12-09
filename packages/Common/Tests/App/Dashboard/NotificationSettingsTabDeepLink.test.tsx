import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement, useEffect } from "react";
import {
  BrowserRouter,
  Route as RouterRoute,
  Routes,
  useLocation,
  useNavigate,
} from "react-router-dom";
import ShiftRemindersCard from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/CalendarFeed/ShiftRemindersCard";
import NotificationSettings, {
  NOTIFICATION_SETTINGS_SECTIONS_BY_TAB,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/UserSettings/NotificationSettings";
import { NotificationMatrixSection } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationMatrix";
import ConnectedWorkspaces from "../../../../App/FeatureSet/Dashboard/src/Utils/Workspace/ConnectedWorkspaces";
import UserNotificationSetting from "../../../Models/DatabaseModels/UserNotificationSetting";
import UserOnCallShiftReminder from "../../../Models/DatabaseModels/UserOnCallShiftReminder";
import Route from "../../../Types/API/Route";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import Includes from "../../../Types/BaseDatabase/Includes";
import Query from "../../../Types/BaseDatabase/Query";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import NotificationSettingsTab, {
  DEFAULT_NOTIFICATION_SETTINGS_TAB,
  NOTIFICATION_SETTINGS_SHIFT_REMINDERS_ANCHOR,
  NOTIFICATION_SETTINGS_SHIFT_REMINDER_EVENTS,
  NOTIFICATION_SETTINGS_TABS,
  NOTIFICATION_SETTINGS_TAB_BY_EVENT_TYPE,
  NOTIFICATION_SETTINGS_TAB_NAMES,
  NOTIFICATION_SETTINGS_TAB_QUERY_PARAM,
  getHighlightedNotificationEventsForHash,
  getNotificationSettingsTabByName,
  getNotificationSettingsTabForEventType,
  getNotificationSettingsTabQuery,
  getNotificationSettingsTabQueryForEventType,
  readNotificationSettingsTab,
} from "../../../Types/NotificationSetting/NotificationSettingsTab";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import User from "../../../UI/Utils/User";
import { stubDashboardCustomNotificationChannels } from "./CustomNotificationChannelsStub";
import {
  resetNotificationChannelReadiness,
  stubNotificationChannelReadiness,
} from "./NotificationChannelReadinessStub";
import { stubDashboardSecurityCaseValues } from "./SecurityCaseValuesStub";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const USER_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const PAGE_PATH: string = `/dashboard/${PROJECT_ID.toString()}/user-settings/notification-settings`;
const CALENDAR_FEED_PATH: string = `/dashboard/${PROJECT_ID.toString()}/user-settings/calendar-feed`;

describe("NotificationSettingsTab helpers", () => {
  test("readNotificationSettingsTab parses every valid slug forgivingly and rejects unknown values", () => {
    for (const tab of NOTIFICATION_SETTINGS_TABS) {
      expect(readNotificationSettingsTab(tab)).toBe(tab);
      expect(readNotificationSettingsTab(`  ${tab.toUpperCase()}  `)).toBe(tab);
    }

    expect(readNotificationSettingsTab("Incidents tab")).toBeNull();
    expect(readNotificationSettingsTab("unknown")).toBeNull();
    expect(readNotificationSettingsTab("")).toBeNull();
    expect(readNotificationSettingsTab(null)).toBeNull();
    expect(readNotificationSettingsTab(undefined)).toBeNull();
  });

  test("getNotificationSettingsTabByName maps every display name back to its slug", () => {
    for (const tab of NOTIFICATION_SETTINGS_TABS) {
      expect(
        getNotificationSettingsTabByName(NOTIFICATION_SETTINGS_TAB_NAMES[tab]),
      ).toBe(tab);
    }

    expect(getNotificationSettingsTabByName("Nonexistent")).toBeNull();
  });

  test("getNotificationSettingsTabQuery uses bare address for Incidents and ?tab=<slug> for every other tab", () => {
    expect(DEFAULT_NOTIFICATION_SETTINGS_TAB).toBe(
      NotificationSettingsTab.Incidents,
    );
    expect(
      getNotificationSettingsTabQuery(NotificationSettingsTab.Incidents),
    ).toEqual({});

    for (const tab of NOTIFICATION_SETTINGS_TABS) {
      if (tab === DEFAULT_NOTIFICATION_SETTINGS_TAB) {
        continue;
      }

      expect(getNotificationSettingsTabQuery(tab)).toEqual({
        [NOTIFICATION_SETTINGS_TAB_QUERY_PARAM]: tab,
      });
    }
  });

  test("every event rendered in NotificationSettings maps to the exact same tab in Common", () => {
    const renderedEvents: Set<NotificationSettingEventType> = new Set();

    for (const tab of NOTIFICATION_SETTINGS_TABS) {
      const sections: ReadonlyArray<NotificationMatrixSection> =
        NOTIFICATION_SETTINGS_SECTIONS_BY_TAB[tab];

      for (const section of sections) {
        for (const event of section.events) {
          renderedEvents.add(event.type);
          expect(NOTIFICATION_SETTINGS_TAB_BY_EVENT_TYPE[event.type]).toBe(tab);
          expect(getNotificationSettingsTabForEventType(event.type)).toBe(tab);
          expect(
            getNotificationSettingsTabQueryForEventType(event.type),
          ).toEqual(getNotificationSettingsTabQuery(tab));
        }
      }
    }

    // Every NotificationSettingEventType enum value is rendered and mapped.
    for (const eventType of Object.values(NotificationSettingEventType)) {
      expect(renderedEvents.has(eventType)).toBe(true);
    }
  });

  test("getHighlightedNotificationEventsForHash resolves #shift-reminders and ignores unknown hashes", () => {
    expect(
      getHighlightedNotificationEventsForHash(
        `#${NOTIFICATION_SETTINGS_SHIFT_REMINDERS_ANCHOR}`,
      ),
    ).toEqual([...NOTIFICATION_SETTINGS_SHIFT_REMINDER_EVENTS]);
    expect(getHighlightedNotificationEventsForHash("SHIFT-REMINDERS")).toEqual([
      ...NOTIFICATION_SETTINGS_SHIFT_REMINDER_EVENTS,
    ]);
    expect(getHighlightedNotificationEventsForHash("#other")).toEqual([]);
    expect(getHighlightedNotificationEventsForHash("")).toEqual([]);
    expect(getHighlightedNotificationEventsForHash(null)).toEqual([]);
    expect(getHighlightedNotificationEventsForHash(undefined)).toEqual([]);
  });
});

describe("User Settings > Notification Settings tab deep-linking", () => {
  let rows: Array<UserNotificationSetting>;
  const originalScrollIntoView: typeof Element.prototype.scrollIntoView =
    Element.prototype.scrollIntoView;

  beforeEach(() => {
    window.localStorage.clear();
    window.history.replaceState({}, "", PAGE_PATH);
    ConnectedWorkspaces.reset();
    ConnectedWorkspaces.setFetcher(async (): Promise<Array<WorkspaceType>> => {
      return [WorkspaceType.Slack];
    });

    rows = Object.values(NotificationSettingEventType).map(
      (
        eventType: NotificationSettingEventType,
        index: number,
      ): UserNotificationSetting => {
        const row: UserNotificationSetting = new UserNotificationSetting();
        row._id = `33333333-3333-4333-8333-${String(index).padStart(12, "0")}`;
        row.projectId = PROJECT_ID;
        row.userId = USER_ID;
        row.eventType = eventType;
        row.alertByEmail = true;
        row.alertByPush = true;
        return row;
      },
    );

    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(User, "getUserId").mockReturnValue(USER_ID);
    stubDashboardSecurityCaseValues();
    stubDashboardCustomNotificationChannels();
    stubNotificationChannelReadiness();
    jest
      .spyOn(ModelAPI, "getCommonHeaders")
      .mockReturnValue({ tenantid: PROJECT_ID.toString() });
    jest
      .spyOn(API, "getFriendlyMessage")
      .mockImplementation((err: unknown): string => {
        return err instanceof Error || err instanceof HTTPErrorResponse
          ? err.message
          : "Request failed";
      });
    jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation(
        async (data: Parameters<typeof ModelAPI.getList>[0]): Promise<any> => {
          if (data.modelType === UserOnCallShiftReminder) {
            return { data: [], count: 0 };
          }

          const query: Query<UserNotificationSetting> = data.query;
          const eventTypes: Array<string> = (query.eventType as Includes)
            .values as Array<string>;
          const settings: Array<UserNotificationSetting> = rows.filter(
            (row: UserNotificationSetting): boolean => {
              return eventTypes.includes(row.eventType!);
            },
          );
          return { data: settings, count: settings.length };
        },
      );
  });

  afterEach(() => {
    cleanup();
    Element.prototype.scrollIntoView = originalScrollIntoView;
    jest.restoreAllMocks();
    ConnectedWorkspaces.setFetcher(null);
    ConnectedWorkspaces.reset();
    resetNotificationChannelReadiness();
    window.history.replaceState({}, "", "/");
  });

  function renderPage(): void {
    render(
      <NotificationSettings
        pageRoute={new Route("/user-settings/notification-settings")}
        currentProject={null}
        hasPaymentMethod={true}
      />,
    );
  }

  function selectedTabName(): string {
    return (
      screen
        .getAllByRole("tab")
        .find((tab: HTMLElement): boolean => {
          return tab.getAttribute("aria-selected") === "true";
        })
        ?.textContent?.trim() || ""
    );
  }

  test.each([
    [NotificationSettingsTab.Incidents, "Incidents", "Incident created", ""],
    [NotificationSettingsTab.Alerts, "Alerts", "Alert created", "?tab=alerts"],
    [
      NotificationSettingsTab.Monitoring,
      "Monitoring",
      "Monitor created",
      "?tab=monitoring",
    ],
    [
      NotificationSettingsTab.StatusPages,
      "Status Pages",
      "Status page created",
      "?tab=status-pages",
    ],
    [
      NotificationSettingsTab.ScheduledMaintenance,
      "Scheduled Maintenance",
      "Maintenance event created",
      "?tab=scheduled-maintenance",
    ],
    [
      NotificationSettingsTab.OnCall,
      "On-Call",
      "Before my on-call shift starts",
      "?tab=on-call",
    ],
    [
      NotificationSettingsTab.Security,
      "Security",
      "New security case",
      "?tab=security",
    ],
  ])(
    "?tab=%s opens the %s tab and shows %s",
    async (
      slug: NotificationSettingsTab,
      tabName: string,
      sampleEventLabel: string,
      expectedSearch: string,
    ) => {
      window.history.replaceState({}, "", `${PAGE_PATH}?tab=${slug}`);
      renderPage();

      await waitFor(() => {
        expect(selectedTabName()).toBe(tabName);
      });
      expect(await screen.findByText(sampleEventLabel)).toBeInTheDocument();
      expect(window.location.search).toBe(expectedSearch);
    },
  );

  test("bare address and unknown ?tab= values fall back cleanly to Incidents", async () => {
    for (const url of [PAGE_PATH, `${PAGE_PATH}?tab=unknown-tab`]) {
      window.history.replaceState({}, "", url);
      renderPage();

      await waitFor(() => {
        expect(selectedTabName()).toBe("Incidents");
      });
      expect(await screen.findByText("Incident created")).toBeInTheDocument();
      expect(window.location.search).toBe("");
      cleanup();
    }
  });

  test("switching tabs keeps ?tab= in sync and returning to Incidents restores the bare URL", async () => {
    window.history.replaceState({}, "", PAGE_PATH);
    renderPage();

    await screen.findByText("Incident created");
    expect(window.location.search).toBe("");

    fireEvent.click(screen.getByRole("tab", { name: "On-Call" }));
    await waitFor(() => {
      expect(selectedTabName()).toBe("On-Call");
    });
    expect(window.location.search).toBe("?tab=on-call");
    expect(
      await screen.findByText("Before my on-call shift starts"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "Security" }));
    await waitFor(() => {
      expect(selectedTabName()).toBe("Security");
    });
    expect(window.location.search).toBe("?tab=security");

    fireEvent.click(screen.getByRole("tab", { name: "Incidents" }));
    await waitFor(() => {
      expect(selectedTabName()).toBe("Incidents");
    });
    expect(window.location.search).toBe("");
  });

  test("browser popstate navigation updates the active tab repeatedly", async () => {
    window.history.replaceState({}, "", PAGE_PATH);
    renderPage();

    await screen.findByText("Incident created");

    act(() => {
      window.history.replaceState({}, "", `${PAGE_PATH}?tab=on-call`);
      window.dispatchEvent(new PopStateEvent("popstate"));
    });

    await waitFor(() => {
      expect(selectedTabName()).toBe("On-Call");
    });

    fireEvent.click(screen.getByRole("tab", { name: "Alerts" }));
    await waitFor(() => {
      expect(selectedTabName()).toBe("Alerts");
    });

    // Navigating back to the same ?tab=on-call again still updates the tab.
    act(() => {
      window.history.replaceState({}, "", `${PAGE_PATH}?tab=on-call`);
      window.dispatchEvent(new PopStateEvent("popstate"));
    });

    await waitFor(() => {
      expect(selectedTabName()).toBe("On-Call");
    });
  });

  test("?tab=on-call#shift-reminders highlights and scrolls to the shift reminder rows, and clears on tab switch", async () => {
    const scrollIntoViewMock: Mock<typeof Element.prototype.scrollIntoView> =
      jest.fn<typeof Element.prototype.scrollIntoView>();
    Element.prototype.scrollIntoView = scrollIntoViewMock;

    window.history.replaceState(
      {},
      "",
      `${PAGE_PATH}?tab=on-call#${NOTIFICATION_SETTINGS_SHIFT_REMINDERS_ANCHOR}`,
    );
    renderPage();

    const beforeShiftText: HTMLElement = await screen.findByText(
      "Before my on-call shift starts",
    );
    const reassignedText: HTMLElement = await screen.findByText(
      "My upcoming on-call shift is reassigned",
    );
    const onCallRosterText: HTMLElement =
      await screen.findByText("You go on-call");

    const beforeShiftRow: HTMLElement | null =
      beforeShiftText.closest("[data-event-type]");
    const reassignedRow: HTMLElement | null =
      reassignedText.closest("[data-event-type]");
    const onCallRosterRow: HTMLElement | null =
      onCallRosterText.closest("[data-event-type]");

    expect(selectedTabName()).toBe("On-Call");
    expect(beforeShiftRow).toHaveAttribute("data-highlighted", "true");
    expect(reassignedRow).toHaveAttribute("data-highlighted", "true");
    expect(onCallRosterRow).not.toHaveAttribute("data-highlighted");
    await waitFor(() => {
      expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);
    });

    // Switching away from On-Call clears the highlight and removes the hash.
    fireEvent.click(screen.getByRole("tab", { name: "Incidents" }));
    await waitFor(() => {
      expect(selectedTabName()).toBe("Incidents");
    });
    expect(window.location.hash).toBe("");

    // Switching back to On-Call no longer highlights the rows.
    fireEvent.click(screen.getByRole("tab", { name: "On-Call" }));
    const rowAfterReturn: HTMLElement | null = (
      await screen.findByText("Before my on-call shift starts")
    ).closest("[data-event-type]");
    expect(rowAfterReturn).not.toHaveAttribute("data-highlighted");
  });

  test('clicking "Choose how reminders reach you" navigates straight to the On-Call tab with shift reminders highlighted', async () => {
    const scrollIntoViewMock: Mock<typeof Element.prototype.scrollIntoView> =
      jest.fn<typeof Element.prototype.scrollIntoView>();
    Element.prototype.scrollIntoView = scrollIntoViewMock;

    window.history.replaceState({}, "", CALENDAR_FEED_PATH);

    const Harness: FunctionComponent = (): ReactElement => {
      const navigate: ReturnType<typeof useNavigate> = useNavigate();
      const location: ReturnType<typeof useLocation> = useLocation();

      Navigation.setNavigateHook(navigate);
      Navigation.setLocation(location);

      useEffect(() => {
        Navigation.setNavigateHook(navigate);
        Navigation.setLocation(location);
      }, [navigate, location]);

      return (
        <Routes>
          <RouterRoute
            path="/dashboard/:projectId/user-settings/calendar-feed"
            element={
              <ShiftRemindersCard projectId={PROJECT_ID} userId={USER_ID} />
            }
          />
          <RouterRoute
            path="/dashboard/:projectId/user-settings/notification-settings"
            element={
              <NotificationSettings
                pageRoute={new Route("/user-settings/notification-settings")}
                currentProject={null}
                hasPaymentMethod={true}
              />
            }
          />
        </Routes>
      );
    };

    render(
      <BrowserRouter>
        <Harness />
      </BrowserRouter>,
    );

    const link: HTMLElement = await screen.findByText(
      "Choose how reminders reach you",
    );
    fireEvent.click(link);

    await waitFor(() => {
      expect(window.location.pathname).toBe(PAGE_PATH);
      expect(window.location.search).toBe("?tab=on-call");
      expect(window.location.hash).toBe(
        `#${NOTIFICATION_SETTINGS_SHIFT_REMINDERS_ANCHOR}`,
      );
    });

    await waitFor(() => {
      expect(selectedTabName()).toBe("On-Call");
    });

    const reminderRow: HTMLElement | null = (
      await screen.findByText("Before my on-call shift starts")
    ).closest("[data-event-type]");
    expect(reminderRow).toHaveAttribute("data-highlighted", "true");
    await waitFor(() => {
      expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);
    });
  });
});
